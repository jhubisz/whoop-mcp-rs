use super::*;
use chrono::{Datelike, NaiveDate};
use std::collections::BTreeMap;

type Metrics = BTreeMap<String, f64>;
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Reading {
    /// RFC3339 with explicit offset.
    measured_at: String,
    /// Numeric values only. Keys: weight_kg, waist_cm, chest_cm, hips_cm, arm_cm, thigh_cm, neck_cm, body_fat_pct, bmi, skeletal_muscle_pct, muscle_kg, protein_pct, bmr_kcal, fat_free_kg, subcutaneous_fat_pct, visceral_fat_level, water_pct, bone_kg, metabolic_age.
    metrics: Metrics,
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Source {
    Manual,
    FeelfitCsv,
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Log {
    source: Option<Source>,
    /// Atomic batch of 1–1000 measurements. Identical instants with conflicting metrics reject the batch.
    measurements: Vec<Reading>,
}
fn validate(m: &Metrics) -> Result<(), String> {
    if m.is_empty() {
        return Err("Empty measurement".into());
    }
    for (name, &x) in m {
        let max = match name.as_str() {
            "weight_kg" | "muscle_kg" | "bone_kg" | "fat_free_kg" => 1000.,
            "waist_cm" | "hips_cm" | "chest_cm" | "arm_cm" | "thigh_cm" | "neck_cm" => 500.,
            "body_fat_pct"
            | "skeletal_muscle_pct"
            | "water_pct"
            | "protein_pct"
            | "subcutaneous_fat_pct" => 100.,
            "bmi" | "visceral_fat_level" | "metabolic_age" => 200.,
            "bmr_kcal" => 20000.,
            _ => return Err("Unknown metric. See measurement schema".into()),
        };
        if !(0.0..=max).contains(&x)
            || (x == 0. && !name.ends_with("_pct") && name != "visceral_fat_level")
        {
            return Err(format!("Invalid {name}"));
        }
    }
    Ok(())
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Range {
    /// Inclusive local dates, omit both for all history.
    start: Option<String>,
    end: Option<String>,
    timezone: Option<String>,
    /// Only measurements before local noon.
    morning_only: Option<bool>,
    /// weekly or monthly (default), for trends only.
    interval: Option<String>,
    /// Page size 1–100, default 20. Newest first.
    limit: Option<usize>,
    offset: Option<usize>,
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Compare {
    start_a: String,
    end_a: String,
    start_b: String,
    end_b: String,
    timezone: Option<String>,
    morning_only: Option<bool>,
}
type Rows = Vec<(NaiveDate, String, String, Metrics)>;
async fn rows(db: &SqlitePool, tz: chrono_tz::Tz, morning: bool) -> Result<Rows, String> {
    use chrono::Timelike;
    let items: Vec<(String, String, String)> =
        sqlx::query_as("SELECT at,source,metrics FROM body_log ORDER BY at")
            .fetch_all(db)
            .await
            .map_err(|_| DB_ERROR)?;
    let mut out = vec![];
    for (at, src, raw) in items {
        let t = stamp(&at)?.with_timezone(&tz);
        if morning && t.hour() >= 12 {
            continue;
        }
        out.push((
            t.date_naive(),
            t.to_rfc3339(),
            src,
            serde_json::from_str(&raw).map_err(|_| DB_ERROR)?,
        ))
    }
    Ok(out)
}
type Daily = BTreeMap<NaiveDate, Metrics>;
fn daily(rows: &Rows, a: NaiveDate, b: NaiveDate) -> Daily {
    let mut days = Daily::new();
    for (d, _, _, m) in rows {
        if (a..=b).contains(d) {
            let bucket = days.entry(*d).or_default();
            for (k, v) in m {
                bucket.entry(k.clone()).or_insert(*v);
            }
        }
    }
    days
}
fn round(x: f64) -> f64 {
    (x * 100.).round() / 100.
}
fn summary(days: &Daily) -> Value {
    let mut values = BTreeMap::<&str, Vec<f64>>::new();
    for m in days.values() {
        for (k, v) in m {
            values.entry(k).or_default().push(*v)
        }
    }
    let mut result = json!({"days":days.len(),"metrics":{}});
    for (k, v) in values {
        result["metrics"][k] = json!({"n":v.len(),"mean":round(v.iter().sum::<f64>()/v.len() as f64),"first":v[0],"last":v.last(),"change":(v.len()>1).then(||round(v[v.len()-1]-v[0]))});
    }
    result
}
async fn report(db: &SqlitePool, p: Range, trends: bool) -> Reply {
    let tz = analytics::zone(p.timezone)?;
    let (a, b) = match (p.start, p.end) {
        (Some(a), Some(b)) => analytics::bounds(&a, &b)?,
        (None, None) => (NaiveDate::MIN, NaiveDate::MAX),
        _ => return Err("Supply both dates or neither".into()),
    };
    let n = p.limit.unwrap_or(20);
    if !(1..=100).contains(&n) {
        return Err("limit must be 1..100".into());
    }
    let off = p.offset.unwrap_or_default();
    let mut rows = rows(db, tz, p.morning_only.unwrap_or(false)).await?;
    rows.retain(|(d, ..)| (a..=b).contains(d));
    let days = daily(&rows, a, b);
    let mut out = json!({"timezone":tz.name(),"measurements":rows.len(),"days":days.len()});
    let items: Vec<Value> = if trends {
        let interval = p.interval.as_deref().unwrap_or("monthly");
        if !matches!(interval, "weekly" | "monthly") {
            return Err("Use weekly or monthly".into());
        }
        let mut periods = BTreeMap::<String, Daily>::new();
        out["overall"] = summary(&days);
        for (d, m) in days {
            let key = if interval == "weekly" {
                d.checked_sub_days(chrono::Days::new(d.weekday().num_days_from_monday().into()))
                    .ok_or("Date out of range")?
                    .to_string()
            } else {
                d.format("%Y-%m").to_string()
            };
            periods.entry(key).or_default().insert(d, m);
        }
        periods
            .into_iter()
            .rev()
            .map(|(k, v)| json!({"period":k,"summary":summary(&v)}))
            .collect()
    } else {
        rows.into_iter()
            .rev()
            .map(|(_, t, s, m)| json!({"measured_at":t,"source":s,"metrics":m}))
            .collect()
    };
    out["total"] = json!(items.len());
    out["next_offset"] = json!((off.saturating_add(n) < items.len()).then(|| off + n));
    out["items"] = json!(items.into_iter().skip(off).take(n).collect::<Vec<_>>());
    Ok(out.to_string())
}
#[tool_router(router=body_router,vis="pub(crate)")]
impl Whoop {
    #[tool(
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        ),
        description = "Append manual or FeelFit body measurements to this private journal. Exact timestamp retries with equal measurements are skipped. Never modifies WHOOP."
    )]
    async fn log_body_measurements(&self, Parameters(p): Parameters<Log>) -> Reply {
        if !(1..=1000).contains(&p.measurements.len()) {
            return Err("Use 1..1000 readings".into());
        }
        let source = match p.source.unwrap_or(Source::Manual) {
            Source::Manual => "manual",
            Source::FeelfitCsv => "feelfit_csv",
        };
        let mut tx = self.log_db()?.begin().await.map_err(|_| DB_ERROR)?;
        let mut inserted = 0;
        for r in &p.measurements {
            let at = stamp(&r.measured_at)?.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
            validate(&r.metrics)?;
            let raw = serde_json::to_string(&r.metrics).map_err(|_| DB_ERROR)?;
            let changed =
                sqlx::query("INSERT INTO body_log VALUES(?,?,?) ON CONFLICT(at) DO NOTHING")
                    .bind(&at)
                    .bind(source)
                    .bind(&raw)
                    .execute(&mut *tx)
                    .await
                    .map_err(|_| DB_ERROR)?
                    .rows_affected();
            if changed == 0 {
                let old: String = sqlx::query_scalar("SELECT metrics FROM body_log WHERE at=?")
                    .bind(&at)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(|_| DB_ERROR)?;
                if old != raw {
                    return Err("Conflicting reading at existing instant. Batch rolled back".into());
                }
            } else {
                inserted += 1;
            }
        }
        tx.commit().await.map_err(|_| DB_ERROR)?;
        Ok(json!({"inserted":inserted,"duplicates":p.measurements.len()-inserted}).to_string())
    }
    #[tool(
        annotations(read_only_hint = true, open_world_hint = false),
        description = "List body readings by local date, newest first. Europe/Warsaw default."
    )]
    async fn get_body_measurements(&self, Parameters(p): Parameters<Range>) -> Reply {
        report(self.log_db()?, p, false).await
    }
    #[tool(
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Weekly or monthly body trends. First available reading per metric per local day. Counts, means and first-to-last changes."
    )]
    async fn get_body_trends(&self, Parameters(p): Parameters<Range>) -> Reply {
        report(self.log_db()?, p, true).await
    }
    #[tool(
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Compare body metrics over inclusive local date ranges. First daily reading per metric. Mean differences B minus A."
    )]
    async fn compare_body_periods(&self, Parameters(p): Parameters<Compare>) -> Reply {
        let (a, b) = analytics::bounds(&p.start_a, &p.end_a)?;
        let (c, d) = analytics::bounds(&p.start_b, &p.end_b)?;
        let tz = analytics::zone(p.timezone)?;
        let r = rows(self.log_db()?, tz, p.morning_only.unwrap_or(false)).await?;
        let x = summary(&daily(&r, a, b));
        let y = summary(&daily(&r, c, d));
        let mut delta = json!({});
        for (k, v) in x["metrics"].as_object().ok_or(DB_ERROR)? {
            if let Some((a, b)) = v["mean"].as_f64().zip(y["metrics"][k]["mean"].as_f64()) {
                delta[k] = json!(round(b - a));
            }
        }
        Ok(json!({"timezone":tz.name(),"a":x,"b":y,"mean_delta_b_minus_a":delta}).to_string())
    }
}
