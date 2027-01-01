mod sync;
use anyhow::{Result, ensure};
use axum::{Router, extract::Request, http::StatusCode, middleware};
use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::wrapper::Parameters,
    model::{ServerCapabilities, ServerConfig},
    schemars, tool, tool_router,
    transport::{
        stdio,
        streamable_http_server::{StreamableHttpService, session::local::LocalSessionManager},
    },
};
use sqlx::{SqlitePool, sqlite::SqliteConnectOptions};
use subtle::ConstantTimeEq;

#[derive(Clone)]
struct Whoop {
    db: SqlitePool,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Range {
    /// Inclusive UTC calendar date YYYY-MM-DD
    start: String,
    /// Inclusive UTC calendar date YYYY-MM-DD
    end: String,
}
impl Range {
    fn bounds(&self) -> Result<(String, String)> {
        let a = self.start.parse::<chrono::NaiveDate>()?;
        let b = self.end.parse::<chrono::NaiveDate>()?;
        ensure!(a <= b, "reversed dates");
        Ok((a.to_string(), b.to_string()))
    }
}

async fn summary(db: &SqlitePool, range: Range) -> Result<String> {
    let (start, end) = range.bounds()?;
    let json: String = sqlx::query_scalar(
        r#"
 SELECT json_object('start_utc',?1,'end_utc',?2,
 'scored_recoveries',count(*) filter(where kind='recovery'),
 'mean_recovery_pct',round(avg(body->>'$.score.recovery_score'),2),
 'mean_hrv_ms',round(avg(body->>'$.score.hrv_rmssd_milli'),2),
 'mean_resting_bpm',round(avg(body->>'$.score.resting_heart_rate'),2),
 'main_sleeps',count(*) filter(where kind='sleep' and body->>'$.nap'=0),
 'mean_sleep_hours',round(avg(case when kind='sleep' and body->>'$.nap'=0 then
 (json_extract(body,'$.score.stage_summary.total_light_sleep_time_milli')+
 json_extract(body,'$.score.stage_summary.total_slow_wave_sleep_time_milli')+
 json_extract(body,'$.score.stage_summary.total_rem_sleep_time_milli'))/3600000.0 end),2),
 'mean_cycle_strain',round(avg(body->>'$.score.strain') filter(where kind='cycle'),2),
 'workouts',count(*) filter(where kind='workout'),
 'workouts_by_sport',json((select json_group_object(s,n) from
 (select coalesce(body->>'$.sport_name','unknown') s,count(*) n from records
 where kind='workout' and day between ?1 and ?2 and body->>'$.score_state'='SCORED' group by 1))))
 FROM records where day between ?1 and ?2 and body->>'$.score_state'='SCORED'
 "#,
    )
    .bind(start)
    .bind(end)
    .fetch_one(db)
    .await?;
    Ok(json)
}
#[tool_router]
impl Whoop {
    #[tool(
        description = "Return record counts, date coverage and last completed sync per WHOOP collection. Check before interpreting missing data."
    )]
    async fn coverage(&self) -> Result<String, String> {
        sqlx::query_scalar::<_,String>("SELECT json_group_array(json_object('collection',kind,'first',first_day,'last',last_day,'records',n,'synced_utc',synced)) FROM (select kind,min(day) first_day,max(day) last_day,count(*) n from records group by kind) left join sync_log using(kind)").fetch_one(&self.db).await.map_err(|_|"Database error".into())
    }
    #[tool(
        description = "Aggregate scored WHOOP data over inclusive UTC dates. Sleep uses end, recovery creation, cycles and workouts start. Call twice for period comparisons. Empty averages are null."
    )]
    async fn period_summary(&self, Parameters(range): Parameters<Range>) -> Result<String, String> {
        if range.bounds().is_err() {
            return Err("Expected ordered dates in YYYY-MM-DD".into());
        }
        summary(&self.db, range)
            .await
            .map_err(|_| "Database error".into())
    }
}
#[rmcp::tool_handler]
impl ServerHandler for Whoop {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}
async fn http(server: Whoop) -> Result<()> {
    let key = std::env::var("MCP_AUTH_TOKEN")?;
    ensure!(
        key.len() >= 32 && key.bytes().all(|b| b.is_ascii_graphic()),
        "Set a random MCP_AUTH_TOKEN of at least 32 characters"
    );
    let expected = format!("Bearer {key}");
    let service: StreamableHttpService<Whoop, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(server.clone()),
        Default::default(),
        Default::default(),
    );
    let router = Router::new()
        .nest_service("/mcp", service)
        .layer(middleware::from_fn(
            move |req: Request, next: middleware::Next| {
                let granted = req
                    .headers()
                    .get("authorization")
                    .is_some_and(|v| bool::from(v.as_bytes().ct_eq(expected.as_bytes())));
                async move {
                    if granted {
                        Ok(next.run(req).await)
                    } else {
                        Err(StatusCode::UNAUTHORIZED)
                    }
                }
            },
        ));
    let socket =
        tokio::net::TcpListener::bind(std::env::var("MCP_BIND").unwrap_or("127.0.0.1:8080".into()))
            .await?;
    axum::serve(socket, router).await?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cmd = std::env::args().nth(1).unwrap_or("stdio".into());
    if cmd == "login" {
        return sync::login().await;
    }
    let write = matches!(cmd.as_str(), "sync" | "backfill");
    let db = SqlitePool::connect_with(
        SqliteConnectOptions::new()
            .filename("data/whoop.db")
            .read_only(!write)
            .create_if_missing(write)
            .busy_timeout(std::time::Duration::from_secs(10)),
    )
    .await?;
    if write {
        return sync::run(db, cmd == "backfill").await;
    }
    let server = Whoop { db };
    match cmd.as_str() {
        "http" => http(server).await?,
        "stdio" => {
            server.serve(stdio()).await?.waiting().await?;
        }
        _ => anyhow::bail!("Use login, backfill, sync, stdio or http"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    async fn setup() -> SqlitePool {
        let db = SqlitePool::connect("sqlite::memory:").await.unwrap();
        sync::schema(&db).await.unwrap();
        db
    }
    async fn report(db: &SqlitePool) -> Value {
        serde_json::from_str(
            &summary(
                db,
                Range {
                    start: "2023-01-01".into(),
                    end: "2026-12-31".into(),
                },
            )
            .await
            .unwrap(),
        )
        .unwrap()
    }
    #[tokio::test]
    async fn rescore_and_isolate() {
        let db = setup().await;
        let mut r = json!({"cycle_id":-2,"created_at":"2023-01-01T00:00:00Z","user_id":42,"score_state":"PENDING_SCORE","score":{"recovery_score":88}});
        sync::save(&db, "recovery", &[r.clone()]).await.unwrap();
        assert!(report(&db).await["mean_recovery_pct"].is_null());
        r["score_state"] = json!("SCORED");
        sync::save(&db, "recovery", &[r.clone(), r.clone()])
            .await
            .unwrap();
        let stats = report(&db).await;
        assert_eq!(stats["scored_recoveries"], 1);
        assert_eq!(stats["mean_recovery_pct"], 88.0);
        r["user_id"] = json!(7);
        assert!(sync::save(&db, "recovery", &[r]).await.is_err());
    }
    #[tokio::test]
    async fn sports_and_utc() {
        let db = setup().await;
        let w = json!({"id":"a","start":"2027-01-01T00:20:00+01:00","user_id":42,"score_state":"SCORED","sport_name":"boxing","score":{"strain":15}});
        sync::save(&db, "workout", &[w.clone(), w]).await.unwrap();
        let stats = report(&db).await;
        assert_eq!(stats["workouts_by_sport"]["boxing"], 1);
        assert!(stats["mean_cycle_strain"].is_null());
    }
    #[tokio::test]
    async fn exclude_naps() {
        let db = setup().await;
        let mut s = json!({"id":"a","end":"2026-01-01T08:20:00Z","user_id":42,"score_state":"SCORED","nap":false,"score":{"stage_summary":{"total_light_sleep_time_milli":14400000,"total_rem_sleep_time_milli":7200000,"total_slow_wave_sleep_time_milli":3600000}}});
        let main = s.clone();
        s["nap"] = json!(true);
        s["id"] = json!("b");
        sync::save(&db, "sleep", &[main, s]).await.unwrap();
        let stats = report(&db).await;
        assert_eq!(stats["main_sleeps"], 1);
        assert_eq!(stats["mean_sleep_hours"], 7.0);
    }
}
