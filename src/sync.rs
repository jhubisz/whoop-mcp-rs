use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use reqwest::{Client, Url};
use serde_json::Value;
use sqlx::SqlitePool;
use std::{env, fs, io::Write, time::Duration};
const TOKEN: &str = "secrets/token.json";
const CALLBACK: &str = "http://localhost:8765/callback";

fn lock() -> Result<fs::File> {
    lock_at(std::path::Path::new("secrets/sync.lock"))
}

fn lock_at(path: &std::path::Path) -> Result<fs::File> {
    // Windows LockFileEx does not accept an append-only handle.
    let file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
        .with_context(|| format!("Cannot open lock file {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => anyhow::bail!("Another sync or login is active"),
        Err(fs::TryLockError::Error(err)) => {
            return Err(err).with_context(|| format!("Cannot lock {}", path.display()));
        }
    }
    Ok(file)
}
fn client() -> Result<Client> {
    Ok(Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}
#[derive(serde::Deserialize, serde::Serialize)]
struct Tokens {
    access_token: String,
    refresh_token: String,
    expires_in: i64,
    #[serde(default)]
    expires_at: i64,
}

async fn exchange(client: &Client, fields: [(&str, &str); 3]) -> Result<Tokens> {
    let mut form = fields.to_vec();
    let id = env::var("WHOOP_CLIENT_ID")?;
    let secret = env::var("WHOOP_CLIENT_SECRET")?;
    form.extend([
        ("client_id", id.as_str()),
        ("client_secret", secret.as_str()),
    ]);
    let mut tokens = client
        .post("https://api.prod.whoop.com/oauth/oauth2/token")
        .form(&form)
        .send()
        .await?
        .error_for_status()?
        .json::<Tokens>()
        .await?;
    tokens.expires_at = Utc::now().timestamp() + tokens.expires_in;
    let path = format!("secrets/{}.tmp", uuid::Uuid::new_v4());
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.write(true).create_new(true).open(&path)?;
    file.write_all(&serde_json::to_vec(&tokens)?)?;
    file.sync_all()?;
    fs::rename(path, TOKEN)?;
    Ok(tokens)
}

fn authorization_url(id: &str, state: &str) -> Result<Url> {
    let mut url = Url::parse("https://api.prod.whoop.com/oauth/oauth2/auth")?;
    url.query_pairs_mut().extend_pairs([
        ("client_id", id),
        ("state", state),
        ("redirect_uri", CALLBACK),
        ("response_type", "code"),
        (
            "scope",
            "offline read:cycles read:workout read:sleep read:recovery",
        ),
    ]);
    Ok(url)
}

fn callback_code(input: &str, expected: &str) -> Result<String> {
    let redirect = Url::parse(input.trim())?;
    ensure!(
        redirect.as_str().split('?').next() == Some(CALLBACK),
        "Unexpected callback"
    );
    ensure!(
        redirect.fragment().is_none(),
        "Unexpected callback fragment"
    );
    let mut state = None;
    let mut code = None;
    for (key, value) in redirect.query_pairs() {
        match key.as_ref() {
            "state" => ensure!(state.replace(value).is_none(), "Duplicate OAuth state"),
            "code" => ensure!(code.replace(value).is_none(), "Duplicate OAuth code"),
            _ => {}
        }
    }
    let returned = state.context("Missing OAuth state")?;
    if returned.strip_suffix(char::from(39)) == Some(expected) {
        anyhow::bail!(
            "OAuth state mismatch: callback has an extra trailing apostrophe. Start a fresh login. Do not edit the callback."
        );
    }
    ensure!(
        returned == expected,
        "Invalid OAuth state. Start a fresh login."
    );
    Ok(code
        .filter(|s| !s.is_empty())
        .context("Missing code")?
        .into_owned())
}

fn show_login(url: &Url) {
    #[cfg(windows)]
    if env::args().nth(2).as_deref() == Some("--open") {
        // Keep the URL out of the PowerShell program and credentials out of the browser.
        let opened = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Process -FilePath $env:WHOOP_AUTH_URL -ErrorAction Stop",
            ])
            .env("WHOOP_AUTH_URL", url.as_str())
            .env_remove("WHOOP_CLIENT_SECRET")
            .env_remove("MCP_AUTH_TOKEN")
            .status();
        if opened.is_ok_and(|s| s.success()) {
            return;
        }
        eprintln!("Browser launch failed. Open the link manually.");
    }
    eprintln!("Open this URL in your browser:\n{url}");
}

pub async fn login() -> Result<()> {
    let _lock = lock()?;
    let state: String = uuid::Uuid::new_v4().as_bytes()[..8]
        .iter()
        .map(|b| {
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"[(b & 63) as usize]
                as char
        })
        .collect();
    let url = authorization_url(&env::var("WHOOP_CLIENT_ID")?, &state)?;
    show_login(&url);
    eprintln!("Paste the complete localhost redirect URL here:");
    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    let code = callback_code(&input, &state)?;
    exchange(
        &client()?,
        [
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", CALLBACK),
        ],
    )
    .await?;
    Ok(())
}

pub async fn schema(db: &SqlitePool) -> Result<()> {
    sqlx::raw_sql("CREATE TABLE IF NOT EXISTS records(kind TEXT,id TEXT,day TEXT NOT NULL,body TEXT NOT NULL,PRIMARY KEY(kind,id));
 CREATE INDEX IF NOT EXISTS by_day ON records(day);
 CREATE TABLE IF NOT EXISTS sync_log(kind TEXT PRIMARY KEY,synced TEXT);
 CREATE TABLE IF NOT EXISTS owner(id INTEGER PRIMARY KEY CHECK(id=1),account TEXT NOT NULL);").execute(db).await?;
    Ok(())
}
pub async fn save(db: &SqlitePool, kind: &str, rows: &[Value]) -> Result<()> {
    let mut tx = db.begin().await?;
    for row in rows {
        let user = row["user_id"]
            .as_i64()
            .context("Missing user_id")?
            .to_string();
        sqlx::query("INSERT OR IGNORE INTO owner VALUES(1,?)")
            .bind(&user)
            .execute(&mut *tx)
            .await?;
        ensure!(
            sqlx::query_scalar::<_, String>("SELECT account FROM owner")
                .fetch_one(&mut *tx)
                .await?
                == user,
            "Account mismatch, use a separate data directory"
        );
        let (id, stamp) = match kind {
            "recovery" => ("cycle_id", "created_at"),
            "sleep" => ("id", "end"),
            _ => ("id", "start"),
        };
        ensure!(
            row[id].is_string() || row[id].is_number(),
            "Missing record ID"
        );
        let day = DateTime::parse_from_rfc3339(row[stamp].as_str().context("Missing date")?)?
            .with_timezone(&Utc)
            .date_naive()
            .to_string();
        sqlx::query("INSERT INTO records VALUES(?,?,?,?) ON CONFLICT(kind,id) DO UPDATE SET day=excluded.day,body=excluded.body").bind(kind).bind(row[id].to_string()).bind(day).bind(row.to_string()).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}
#[derive(serde::Deserialize)]
struct Page {
    records: Vec<Value>,
    #[serde(alias = "nextToken")]
    next_token: Option<String>,
}
async fn fetch(c: &Client, url: &Url, t: &mut Tokens) -> Result<Page> {
    for attempt in 0..5 {
        if t.expires_at <= Utc::now().timestamp() + 120 {
            *t = exchange(
                c,
                [
                    ("grant_type", "refresh_token"),
                    ("refresh_token", &t.refresh_token),
                    ("scope", "offline"),
                ],
            )
            .await?;
        }
        let r = c
            .get(url.clone())
            .bearer_auth(&t.access_token)
            .send()
            .await
            .map_err(|e| e.without_url())?;
        let status = r.status();
        if status.is_success() {
            return Ok(r.json().await.map_err(|e| e.without_url())?);
        }
        if status.as_u16() == 401 && attempt == 0 {
            t.expires_at = 0;
            continue;
        }
        ensure!(
            attempt < 4 && (status.as_u16() == 429 || status.is_server_error()),
            "WHOOP returned {status}"
        );
        let wait = r
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()?.parse().ok())
            .unwrap_or(1u64 << attempt);
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
    anyhow::bail!("Retry budget exhausted")
}
pub async fn run(db: SqlitePool, full: bool) -> Result<()> {
    let _lock = lock()?;
    let c = client()?;
    let mut t: Tokens = serde_json::from_slice(&fs::read(TOKEN).context("Run login first")?)?;
    pull(
        db,
        full,
        c,
        &mut t,
        "https://api.prod.whoop.com/developer/v2",
    )
    .await
}
async fn pull(db: SqlitePool, full: bool, c: Client, t: &mut Tokens, root: &str) -> Result<()> {
    schema(&db).await?;
    for (kind, path) in [
        ("cycle", "cycle"),
        ("recovery", "recovery"),
        ("sleep", "activity/sleep"),
        ("workout", "activity/workout"),
    ] {
        let since = sqlx::query_scalar::<_, String>("SELECT synced FROM sync_log WHERE kind=?")
            .bind(kind)
            .fetch_optional(&db)
            .await?;
        let end = Utc::now();
        let mut base = Url::parse(&format!("{root}/{path}"))?;
        base.query_pairs_mut()
            .append_pair("limit", "25")
            .append_pair("end", &end.to_rfc3339());
        if let (false, Some(prev)) = (full, since) {
            let start = DateTime::parse_from_rfc3339(&prev)? - chrono::Duration::days(7);
            base.query_pairs_mut()
                .append_pair("start", &start.to_rfc3339());
        }
        let mut url = base.clone();
        let mut seen = std::collections::HashSet::new();
        let mut total = 0;
        loop {
            let page = fetch(&c, &url, t).await?;
            save(&db, kind, &page.records).await?;
            total += page.records.len();
            let Some(cursor) = page.next_token.filter(|s| !s.is_empty()) else {
                break;
            };
            ensure!(seen.insert(cursor.clone()), "Repeated pagination cursor");
            url = base.clone();
            url.query_pairs_mut().append_pair("nextToken", &cursor);
        }
        sqlx::query("INSERT OR REPLACE INTO sync_log VALUES(?,?)")
            .bind(kind)
            .bind(end.to_rfc3339())
            .execute(&db)
            .await?;
        eprintln!("{kind}: {total} processed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn exact_oauth_round_trip() -> Result<()> {
        let expected = "Ab12_-cd";
        let url = authorization_url("client", expected)?;
        let state = url.query_pairs().find(|(k, _)| k == "state").unwrap().1;
        assert_eq!(state, expected);
        let callback = format!("{CALLBACK}?code=example%2Btest&state={state}");
        assert_eq!(callback_code(&callback, expected)?, "example+test");
        for suffix in ["%27", "'", "&state=other", "&code=other"] {
            let err = callback_code(&format!("{callback}{suffix}"), expected).unwrap_err();
            assert!(!err.to_string().contains("example"));
        }
        assert!(callback_code(&callback, "different").is_err());
        Ok(())
    }

    #[test]
    fn exclusive_lock_releases_on_drop() -> Result<()> {
        let path = env::temp_dir().join(format!("whoop-{}.lock", uuid::Uuid::new_v4()));
        let first = lock_at(&path)?;
        assert_eq!(
            lock_at(&path).unwrap_err().to_string(),
            "Another sync or login is active"
        );
        drop(first);
        drop(lock_at(&path)?);
        fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn io_error_preserves_cause() {
        let path = env::temp_dir()
            .join(uuid::Uuid::new_v4().to_string())
            .join("sync.lock");
        let err = lock_at(&path).unwrap_err();
        assert!(err.downcast_ref::<std::io::Error>().is_some());
        assert!(err.to_string().contains("Cannot open lock file"));
    }

    use super::*;
    use axum::{Json, Router, extract::Query, routing::get};
    use serde_json::json;
    #[tokio::test]
    async fn backfill_then_incremental() -> Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let root = format!("http://{}", listener.local_addr()?);
        let app=Router::new().fallback(get(|Query(q):Query<std::collections::HashMap<String,String>>|async move{
 let (id,token)=if q.contains_key("start"){(3,None)}else if q.get("nextToken").map(String::as_str)==Some("a+b/="){(2,None)}else{(1,Some("a+b/="))};
 let stamp="2025-03-01T10:00:00Z";
 Json(json!({"records":[{"id":id,"cycle_id":id,"user_id":42,"start":stamp,"end":stamp,"created_at":stamp}],"next_token":token}))
 }));
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let db = SqlitePool::connect("sqlite::memory:").await?;
        let mut t = Tokens {
            access_token: "test".into(),
            refresh_token: "test".into(),
            expires_in: 1000,
            expires_at: Utc::now().timestamp() + 1000,
        };
        for (full, n) in [(true, 8), (false, 12), (false, 12)] {
            pull(
                db.clone(),
                full,
                Client::builder().no_proxy().build()?,
                &mut t,
                &root,
            )
            .await?;
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT count(*) FROM records")
                    .fetch_one(&db)
                    .await?,
                n
            );
        }
        task.abort();
        Ok(())
    }
}
