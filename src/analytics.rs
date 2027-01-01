//! Local-calendar reporting over a read-only snapshot of WHOOP v2 records.
mod insights;
use chrono::{DateTime, Datelike, Days, NaiveDate as Date, Utc};
use chrono_tz::Tz;
use rmcp::schemars;
use serde::Deserialize;
use serde_json::{Value as V, json};
use sqlx::SqlitePool;
use std::collections::{BTreeMap, HashMap};

type Result<T> = std::result::Result<T, String>;
#[derive(Deserialize, schemars::JsonSchema)]
pub struct Day {
    /// Local YYYY-MM-DD. Defaults to today.
    pub date: Option<String>,
    /// IANA time zone, default Europe/Warsaw.
    pub timezone: Option<String>,
}
#[derive(Deserialize, schemars::JsonSchema)]
pub struct Workouts {
    /// First local date YYYY-MM-DD, inclusive.
    pub start: String,
    /// Last local date YYYY-MM-DD, inclusive.
    pub end: String,
    pub timezone: Option<String>,
    /// Exact WHOOP sport name, e.g. activity or weightlifting.
    pub sport: Option<String>,
    /// 1–50, default 10, newest first.
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}
#[derive(Deserialize, schemars::JsonSchema)]
pub struct Workout {
    pub workout_id: String,
    pub timezone: Option<String>,
}
#[derive(Deserialize, schemars::JsonSchema)]
pub struct Baseline {
    /// Local YYYY-MM-DD to exclude from the reference window. Defaults to today.
    pub date: Option<String>,
    /// Previous calendar days, 1–3650, default 30.
    pub days: Option<u64>,
    pub timezone: Option<String>,
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Interval {
    Weekly,
    Monthly,
}
#[derive(Deserialize, schemars::JsonSchema)]
pub struct Trends {
    pub start: String,
    pub end: String,
    pub interval: Interval,
    pub timezone: Option<String>,
}
#[derive(Deserialize, schemars::JsonSchema)]
pub struct Compare {
    pub start_a: String,
    pub end_a: String,
    pub start_b: String,
    pub end_b: String,
    pub timezone: Option<String>,
}
pub(crate) fn zone(name: Option<String>) -> Result<Tz> {
    name.as_deref()
        .unwrap_or("Europe/Warsaw")
        .parse()
        .map_err(|_| "Unknown IANA timezone".into())
}
fn parse(s: &str) -> Result<Date> {
    let d = s.parse::<Date>().map_err(|_| "Expected YYYY-MM-DD")?;
    if d.year() < 1 || d.year() > 9999 || d.to_string() != s {
        return Err("Expected YYYY-MM-DD".into());
    }
    Ok(d)
}
fn day(s: Option<String>, tz: Tz) -> Result<Date> {
    s.map_or_else(
        || Ok(Utc::now().with_timezone(&tz).date_naive()),
        |s| parse(&s),
    )
}
pub(crate) fn bounds(a: &str, b: &str) -> Result<(Date, Date)> {
    let (a, b) = (parse(a)?, parse(b)?);
    if b < a {
        return Err("End precedes start".into());
    }
    Ok((a, b))
}
fn timestamp(v: &V) -> Option<DateTime<Utc>> {
    v.as_str()?.parse().ok()
}
// Some WHOOP responses use fractions, while published examples use percentages.
fn recorded_pct(raw: &V) -> Option<f64> {
    let x = raw.as_f64()?;
    if !(0.0..=100.0).contains(&x) {
        return None;
    }
    Some(rounded(if x <= 1.0 { x * 100.0 } else { x }))
}
fn rounded(x: f64) -> f64 {
    (x * 100.).round() / 100.
}
fn number(v: &V) -> Option<f64> {
    v.as_f64().map(rounded)
}
fn minutes(v: &V) -> Option<f64> {
    v.as_f64().map(|n| rounded(n / 60000.))
}
fn local(v: &V, tz: Tz) -> Option<String> {
    timestamp(v).map(|t| t.with_timezone(&tz).to_rfc3339())
}

struct Record {
    kind: String,
    date: Date,
    basis: &'static str,
    raw: V,
}
impl Record {
    fn score(&self) -> &V {
        if self.raw["score_state"] == "SCORED" {
            &self.raw["score"]
        } else {
            &V::Null
        }
    }
    fn sleep_ms(&self) -> Option<f64> {
        let s = &self.score()["stage_summary"];
        Some(
            s["total_light_sleep_time_milli"].as_f64()?
                + s["total_rem_sleep_time_milli"].as_f64()?
                + s["total_slow_wave_sleep_time_milli"].as_f64()?,
        )
    }
    fn detail(&self, tz: Tz) -> V {
        let r = &self.raw;
        let s = self.score();
        let mut out = json!({"local_date":self.date.to_string(),"date_basis":self.basis,
            "score_state":r["score_state"],"updated":local(&r["updated_at"],tz)});
        if self.kind != "recovery" {
            out["start"] = json!(local(&r["start"], tz));
            out["end"] = json!(local(&r["end"], tz));
        }
        match self.kind.as_str() {
            "cycle" | "workout" => {
                out["avg_bpm"] = s["average_heart_rate"].clone();
                out["max_bpm"] = s["max_heart_rate"].clone();
                out["energy_kcal"] = json!(s["kilojoule"].as_f64().map(|n| rounded(n / 4.184)));
                if self.kind == "cycle" {
                    out["cycle_strain"] = json!(number(&s["strain"]));
                    out["open"] = json!(r["end"].is_null());
                    out["steps"] = r["step_count"].clone();
                } else {
                    out["workout_id"] = r["id"].clone();
                    out["sport"] = r["sport_name"].clone();
                    out["workout_strain"] = json!(number(&s["strain"]));
                    out["recorded_raw"] = s["percent_recorded"].clone();
                    out["recorded_pct"] = json!(recorded_pct(&s["percent_recorded"]));
                    out["distance_m"] = json!(number(&s["distance_meter"]));
                    out["altitude_gain_m"] = json!(number(&s["altitude_gain_meter"]));
                    out["duration_sec"] = json!(
                        timestamp(&r["end"])
                            .zip(timestamp(&r["start"]))
                            .map(|(b, a)| (b - a).num_seconds())
                            .filter(|n| *n >= 0)
                    );
                    let zones = ["zero", "one", "two", "three", "four", "five"];
                    out["zone_minutes_0_to_5"] = json!(
                        zones.map(|z| minutes(&s["zone_durations"][format!("zone_{z}_milli")]))
                    );
                }
            }
            "sleep" => {
                let st = &s["stage_summary"];
                let need = &s["sleep_needed"];
                let total = [
                    "baseline_milli",
                    "need_from_sleep_debt_milli",
                    "need_from_recent_strain_milli",
                    "need_from_recent_nap_milli",
                ]
                .iter()
                .map(|k| need[*k].as_f64())
                .sum::<Option<f64>>();
                out["nap"] = r["nap"].clone();
                out["asleep_min"] = json!(self.sleep_ms().map(|n| rounded(n / 60000.)));
                out["sleep_need_min"] = json!(total.map(|n| rounded(n / 60000.)));
                out["debt_contribution_min"] = json!(minutes(&need["need_from_sleep_debt_milli"]));
                out["shortfall_min"] = json!(
                    total
                        .zip(self.sleep_ms())
                        .map(|(n, a)| rounded((n - a).max(0.) / 60000.))
                );
                for (key, field) in [
                    ("in_bed", "in_bed"),
                    ("light", "light_sleep"),
                    ("deep", "slow_wave_sleep"),
                    ("rem", "rem_sleep"),
                    ("awake", "awake"),
                    ("no_data", "no_data"),
                ] {
                    out[format!("{key}_min")] =
                        json!(minutes(&st[format!("total_{field}_time_milli")]));
                }
                out["disturbances"] = st["disturbance_count"].clone();
                out["sleep_cycles"] = st["sleep_cycle_count"].clone();
                out["respiratory_rate"] = json!(number(&s["respiratory_rate"]));
                for k in ["efficiency", "performance", "consistency"] {
                    out[format!("{k}_pct")] = json!(number(&s[format!("sleep_{k}_percentage")]));
                }
            }
            "recovery" => {
                for (key, field) in [
                    ("recovery_pct", "recovery_score"),
                    ("hrv_ms", "hrv_rmssd_milli"),
                    ("rhr_bpm", "resting_heart_rate"),
                    ("spo2_pct", "spo2_percentage"),
                    ("skin_temp_c", "skin_temp_celsius"),
                ] {
                    out[key] = json!(number(&s[field]));
                }
                out["calibrating"] = s["user_calibrating"].clone();
            }
            _ => {}
        }
        out
    }
}

// Use the linked main sleep's end even if recovery was rescored much later.
// A single SELECT also avoids mixing snapshots across comparison periods.
async fn load(db: &SqlitePool, tz: Tz, kind: Option<&str>) -> Result<Vec<Record>> {
    let rows=sqlx::query_as::<_,(String,String)>("SELECT kind,body FROM records WHERE ?1 IS NULL OR kind=?1 OR (?1 IN ('cycle','recovery') AND kind='sleep')").bind(kind)
        .fetch_all(db).await.map_err(|_|"Cannot read WHOOP records")?;
    let mut records = Vec::new();
    let mut sleeps = HashMap::new();
    let mut cycles = HashMap::new();
    for (k, body) in rows {
        let raw: V = serde_json::from_str(&body).map_err(|_| "Invalid stored record")?;
        let basis = match k.as_str() {
            "sleep" => "end",
            "recovery" => "created_at",
            _ => "start",
        };
        let date = timestamp(&raw[basis])
            .ok_or("Missing record date")?
            .with_timezone(&tz)
            .date_naive();
        if k == "sleep" && raw["nap"] == false {
            if let Some(id) = raw["id"].as_str() {
                sleeps.insert(id.to_owned(), date);
            }
            if let Some(id) = raw["cycle_id"].as_i64() {
                cycles
                    .entry(id)
                    .and_modify(|d: &mut Date| *d = (*d).max(date))
                    .or_insert(date);
            }
        }
        if kind.is_none_or(|want| want == k) {
            records.push(Record {
                kind: k,
                date,
                basis,
                raw,
            });
        }
    }
    for r in &mut records {
        let wake = match r.kind.as_str() {
            "cycle" => r.raw["id"].as_i64().and_then(|id| cycles.get(&id)),
            "recovery" => r.raw["sleep_id"]
                .as_str()
                .and_then(|id| sleeps.get(id))
                .or_else(|| r.raw["cycle_id"].as_i64().and_then(|id| cycles.get(&id))),
            _ => None,
        };
        if let Some(d) = wake {
            r.date = *d;
            r.basis = "main_sleep_end";
        }
    }
    Ok(records)
}
pub async fn daily(db: &SqlitePool, p: Day, kind: Option<&str>) -> Result<String> {
    let tz = zone(p.timezone)?;
    let d = day(p.date, tz)?;
    let rows = load(db, tz, kind).await?;
    let mut out = json!({"date":d.to_string(),"timezone":tz.name()});
    for k in ["workout", "recovery", "sleep", "cycle"] {
        if kind.is_some_and(|want| want != k) {
            continue;
        }
        let mut items: Vec<_> = rows.iter().filter(|r| r.kind == k && r.date == d).collect();
        items.sort_by_key(|r| timestamp(&r.raw["start"]));
        out[match k {
            "recovery" => "recoveries",
            "cycle" => "cycles",
            "workout" => "workouts",
            _ => "sleeps",
        }] = V::Array(items.iter().map(|r| r.detail(tz)).collect());
    }
    Ok(out.to_string())
}
pub async fn workouts(db: &SqlitePool, p: Workouts) -> Result<String> {
    let tz = zone(p.timezone)?;
    let (a, b) = bounds(&p.start, &p.end)?;
    let n = p.limit.unwrap_or(10);
    if !(1..=50).contains(&n) {
        return Err("limit must be 1..50".into());
    }
    let offset = p.offset.unwrap_or(0);
    let mut rows = load(db, tz, Some("workout")).await?;
    rows.retain(|r| {
        (a..=b).contains(&r.date) && p.sport.as_ref().is_none_or(|s| r.raw["sport_name"] == *s)
    });
    rows.sort_by_cached_key(|r| {
        std::cmp::Reverse((timestamp(&r.raw["start"]), r.raw["id"].to_string()))
    });
    let next = offset.saturating_add(n);
    Ok(json!({"timezone":tz.name(),"total":rows.len(),"next_offset":(next<rows.len()).then_some(next),
      "workouts":rows.iter().skip(offset).take(n).map(|r|r.detail(tz)).collect::<Vec<_>>()}).to_string())
}
pub async fn workout(db: &SqlitePool, p: Workout) -> Result<String> {
    let tz = zone(p.timezone)?;
    let row = load(db, tz, Some("workout"))
        .await?
        .into_iter()
        .find(|r| r.raw["id"].as_str() == Some(p.workout_id.as_str()))
        .ok_or("Workout ID not found")?;
    Ok(json!({"timezone":tz.name(),"workout":row.detail(tz)}).to_string())
}

const METRICS: [&str; 10] = [
    "recovery_pct",
    "hrv_ms",
    "rhr_bpm",
    "spo2_pct",
    "skin_temp_c",
    "sleep_h",
    "sleep_performance_pct",
    "sleep_efficiency_pct",
    "cycle_strain",
    "workout_strain",
];

#[derive(Default)]
struct Stats {
    values: BTreeMap<&'static str, Vec<f64>>,
    sports: BTreeMap<String, usize>,
    pending: usize,
}
impl Stats {
    fn add(&mut self, r: &Record) {
        if r.raw["score_state"] != "SCORED" {
            self.pending += 1;
            return;
        }
        let s = r.score();
        let mut push = |key, v: Option<f64>| {
            if let Some(x) = v {
                self.values.entry(key).or_default().push(x)
            }
        };
        match r.kind.as_str() {
            "recovery" => {
                push("recovery_pct", s["recovery_score"].as_f64());
                push("hrv_ms", s["hrv_rmssd_milli"].as_f64());
                push("rhr_bpm", s["resting_heart_rate"].as_f64());
                push("spo2_pct", s["spo2_percentage"].as_f64());
                push("skin_temp_c", s["skin_temp_celsius"].as_f64());
            }
            "sleep" if r.raw["nap"] == false => {
                push("sleep_h", r.sleep_ms().map(|n| n / 3600000.));
                push(
                    "sleep_performance_pct",
                    s["sleep_performance_percentage"].as_f64(),
                );
                push(
                    "sleep_efficiency_pct",
                    s["sleep_efficiency_percentage"].as_f64(),
                );
            }
            "cycle" if !r.raw["end"].is_null() => push("cycle_strain", s["strain"].as_f64()),
            "workout" => {
                push("workout_strain", s["strain"].as_f64());
                *self
                    .sports
                    .entry(r.raw["sport_name"].as_str().unwrap_or("unknown").to_owned())
                    .or_default() += 1;
            }
            _ => {}
        }
    }
    fn period(rows: &[Record], a: Date, b: Date) -> Self {
        let mut stats = Self::default();
        for r in rows.iter().filter(|r| (a..=b).contains(&r.date)) {
            stats.add(r);
        }
        stats
    }
    fn mean(&self, k: &str) -> Option<f64> {
        let v = self.values.get(k)?;
        Some(v.iter().sum::<f64>() / v.len() as f64)
    }
    fn report(&self, a: Date, b: Date, baseline: bool) -> V {
        let mut result = json!({"start":a.to_string(),"end":b.to_string(),"days":(b-a).num_days()+1,
           "workouts":self.sports.values().sum::<usize>(),"workouts_by_sport":self.sports,
           "unscored_records":self.pending,"means":{},"samples":{}});
        for k in METRICS {
            let xs = self.values.get(k).map(Vec::as_slice).unwrap_or_default();
            let m = self.mean(k);
            result["samples"][k] = json!(xs.len());
            result["means"][k] = json!(m.map(rounded));
            if baseline {
                result["stddev"][k] = json!(m.filter(|_| xs.len() > 1).map(|avg| {
                    rounded(
                        (xs.iter().map(|v| (v - avg).powi(2)).sum::<f64>() / (xs.len() - 1) as f64)
                            .sqrt(),
                    )
                }));
            }
        }
        result
    }
}
pub async fn baseline(db: &SqlitePool, p: Baseline) -> Result<String> {
    let tz = zone(p.timezone)?;
    let d = day(p.date, tz)?;
    let days = p.days.unwrap_or(30);
    if !(1..=3650).contains(&days) {
        return Err("days must be 1..3650".into());
    }
    let a = d
        .checked_sub_days(Days::new(days))
        .filter(|x| x.year() > 0)
        .ok_or("Date outside supported range")?;
    let b = d.pred_opt().ok_or("Invalid date")?;
    let rows = load(db, tz, None).await?;
    Ok(
        json!({"timezone":tz.name(),"baseline":Stats::period(&rows,a,b).report(a,b,true)})
            .to_string(),
    )
}
pub async fn compare(db: &SqlitePool, p: Compare) -> Result<String> {
    let tz = zone(p.timezone)?;
    let (a, b) = bounds(&p.start_a, &p.end_a)?;
    let (c, d) = bounds(&p.start_b, &p.end_b)?;
    let rows = load(db, tz, None).await?;
    let x = Stats::period(&rows, a, b);
    let y = Stats::period(&rows, c, d);
    let mut delta = json!({});
    for k in METRICS {
        delta[k] = json!(x.mean(k).zip(y.mean(k)).map(|(v, w)| rounded(w - v)));
    }
    Ok(json!({"timezone":tz.name(),"a":x.report(a,b,false),"b":y.report(c,d,false),"mean_delta_b_minus_a":delta}).to_string())
}
pub async fn trends(db: &SqlitePool, p: Trends) -> Result<String> {
    let tz = zone(p.timezone)?;
    let (mut a, b) = bounds(&p.start, &p.end)?;
    let mut periods = Vec::new();
    let rows = load(db, tz, None).await?;
    while a <= b {
        if periods.len() == 104 {
            return Err("Maximum 104 periods. Shorten range or use monthly.".into());
        }
        let end = match p.interval {
            Interval::Weekly => a + Days::new(6 - u64::from(a.weekday().num_days_from_monday())),
            Interval::Monthly => a.with_day(1).unwrap() + chrono::Months::new(1) - Days::new(1),
        }
        .min(b);
        periods.push(Stats::period(&rows, a, end).report(a, end, false));
        a = end + Days::new(1);
    }
    Ok(json!({"timezone":tz.name(),"periods":periods}).to_string())
}

// One snapshot, including the following morning even for the final requested day.
#[derive(Default)]
pub(crate) struct TrainingDay {
    pub peak_strain: Option<f64>,
    pub recoveries: Vec<f64>,
}
pub(crate) async fn training_days(db: &SqlitePool, tz: Tz) -> Result<HashMap<Date, TrainingDay>> {
    let mut days = HashMap::<Date, TrainingDay>::new();
    for r in load(db, tz, None).await? {
        let s = r.score();
        match r.kind.as_str() {
            "workout" => {
                if let Some(x) = s["strain"].as_f64().filter(|x| (0.0..=21.).contains(x)) {
                    let peak = &mut days.entry(r.date).or_default().peak_strain;
                    *peak = Some(peak.unwrap_or(x).max(x));
                }
            }
            "recovery" if r.basis == "main_sleep_end" => {
                if let Some(x) = s["recovery_score"]
                    .as_f64()
                    .filter(|x| (0.0..=100.).contains(x))
                {
                    days.entry(r.date).or_default().recoveries.push(x);
                }
            }
            _ => {}
        }
    }
    Ok(days)
}

#[derive(Default)]
pub(crate) struct Pairs {
    points: Vec<(f64, f64)>,
    missing: usize,
}
impl Pairs {
    pub(crate) fn add(&mut self, x: f64, y: Option<f64>) {
        if let Some(y) = y {
            self.points.push((x, y))
        } else {
            self.missing += 1
        }
    }
    pub(crate) fn report(&self) -> V {
        let n = self.points.len();
        let mut r = None;
        let mut reason = None;
        if n < 5 {
            reason = Some("insufficient_pairs")
        } else {
            let (x, y) = self
                .points
                .iter()
                .fold((0., 0.), |(a, b), (x, y)| (a + x, b + y));
            let (mut xx, mut yy, mut xy) = (0., 0., 0.);
            for (a, b) in &self.points {
                let (u, v) = (a - x / n as f64, b - y / n as f64);
                xx += u * u;
                yy += v * v;
                xy += u * v;
            }
            if self.points.iter().all(|p| p.0 == self.points[0].0)
                || self.points.iter().all(|p| p.1 == self.points[0].1)
            {
                reason = Some("no_variation")
            } else {
                r = Some((xy / (xx * yy).sqrt()).clamp(-1., 1.))
            }
        }
        json!({"pairs":n,"excluded_missing_or_ambiguous_morning":self.missing,"pearson_r":r,"reason":reason})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync;
    #[test]
    fn pearson_limits() {
        let mut p = Pairs::default();
        p.add(0., None);
        for i in 1..5 {
            p.add(i as f64, Some(90. - i as f64));
        }
        assert_eq!(p.report()["reason"], "insufficient_pairs");
        p.add(5., Some(85.));
        assert_eq!(p.report()["pearson_r"], -1.);
        for point in &mut p.points {
            point.0 = 0.1;
        }
        assert_eq!(p.report()["reason"], "no_variation");
    }

    async fn db() -> SqlitePool {
        let db = SqlitePool::connect("sqlite::memory:").await.unwrap();
        sync::schema(&db).await.unwrap();
        db
    }
    fn decode(s: String) -> V {
        serde_json::from_str(&s).unwrap()
    }
    fn query(s: &str) -> Day {
        Day {
            date: Some(s.into()),
            timezone: None,
        }
    }
    #[tokio::test]
    async fn midnight_sleep_and_late_recovery() {
        let db = db().await;
        let sleep = json!({"id":"night","user_id":42,"cycle_id":-25,"nap":false,"end":"2027-01-01T06:00:00Z","score_state":"SCORED","score":{
        "stage_summary":{"total_light_sleep_time_milli":14400000,"total_rem_sleep_time_milli":7200000,"total_slow_wave_sleep_time_milli":3600000,"disturbance_count":7},
        "sleep_needed":{"baseline_milli":28800000,"need_from_recent_strain_milli":600000,"need_from_sleep_debt_milli":1200000,"need_from_recent_nap_milli":-300000}
        }});
        let mut nap = sleep.clone();
        nap["nap"] = json!(true);
        nap["id"] = json!("nap");
        nap["end"] = json!("2027-01-02T13:00:00Z");
        sync::save(&db, "sleep", &[sleep, nap]).await.unwrap();
        sync::save(&db,"recovery",&[json!({"cycle_id":-25,"sleep_id":"night","created_at":"2027-01-03T08:00:00Z","user_id":42,"score_state":"SCORED","score":{"recovery_score":66,"spo2_percentage":95.8}})]).await.unwrap();
        sync::save(&db,"cycle",&[json!({"id":-25,"start":"2026-12-31T21:30:00Z","user_id":42,"score_state":"SCORED","score":{"strain":9.2,"kilojoule":4184}})]).await.unwrap();
        let data = decode(daily(&db, query("2027-01-01"), None).await.unwrap());
        assert_eq!(data["sleeps"][0]["shortfall_min"], 85.0);
        assert_eq!(data["sleeps"][0]["disturbances"], 7);
        assert_eq!(data["recoveries"][0]["recovery_pct"], 66.0);
        assert_eq!(data["cycles"][0]["energy_kcal"], 1000.0);
        assert_eq!(data["cycles"][0]["open"], true);
        assert!(!data.to_string().contains("user_id"));
        let b = decode(
            baseline(
                &db,
                Baseline {
                    date: Some("2027-01-03".into()),
                    days: Some(2),
                    timezone: None,
                },
            )
            .await
            .unwrap(),
        );
        assert_eq!(b["baseline"]["samples"]["sleep_h"], 1);
        assert_eq!(b["baseline"]["samples"]["cycle_strain"], 0);
        assert!(b["baseline"]["means"]["hrv_ms"].is_null());
    }
    #[tokio::test]
    async fn dst_filter_paging_and_pending() {
        let db = db().await;
        let w = json!({"id":"dst","user_id":42,"start":"2026-10-25T00:15:00Z","end":"2026-10-25T01:15:00Z","sport_name":"walking","score_state":"SCORED","score":{"zone_durations":{"zone_zero_milli":0,"zone_five_milli":90000},"kilojoule":418.4}});
        let mut pending = w.clone();
        pending["id"] = json!("pending");
        pending["score_state"] = json!("PENDING_SCORE");
        pending["start"] = json!("2026-10-25T01:00:00Z");
        sync::save(&db, "workout", &[pending, w]).await.unwrap();
        let page = |off| Workouts {
            start: "2026-10-25".into(),
            end: "2026-10-25".into(),
            limit: Some(1),
            offset: Some(off),
            timezone: None,
            sport: Some("walking".into()),
        };
        let first = decode(workouts(&db, page(0)).await.unwrap());
        assert_eq!(first["next_offset"], 1);
        assert!(first["workouts"][0]["energy_kcal"].is_null());
        let next = decode(workouts(&db, page(1)).await.unwrap());
        let r = &next["workouts"][0];
        assert_eq!(r["duration_sec"], 3600);
        assert_eq!(r["start"], "2026-10-25T02:15:00+02:00");
        assert_eq!(r["end"], "2026-10-25T02:15:00+01:00");
        assert_eq!(
            r["zone_minutes_0_to_5"],
            json!([0.0, null, null, null, null, 1.5])
        );
        assert_eq!(r["energy_kcal"], 100.0);
        assert!(next["next_offset"].is_null());
    }
    #[tokio::test]
    async fn windows_and_deltas() {
        let db = db().await;
        for (i, n) in [54, 56, 60].into_iter().enumerate() {
            sync::save(&db,"recovery",&[json!({"cycle_id":i,"user_id":42,"created_at":format!("2027-01-0{}T06:00:00Z",i+1),"score_state":"SCORED","score":{"hrv_rmssd_milli":n}})]).await.unwrap();
        }
        let b = decode(
            baseline(
                &db,
                Baseline {
                    days: Some(2),
                    date: Some("2027-01-03".into()),
                    timezone: None,
                },
            )
            .await
            .unwrap(),
        );
        assert_eq!(b["baseline"]["means"]["hrv_ms"], 55.0);
        assert_eq!(b["baseline"]["stddev"]["hrv_ms"], 1.41);
        let c = decode(
            compare(
                &db,
                Compare {
                    start_a: "2027-01-01".into(),
                    end_a: "2027-01-02".into(),
                    start_b: "2027-01-03".into(),
                    end_b: "2027-01-03".into(),
                    timezone: None,
                },
            )
            .await
            .unwrap(),
        );
        assert_eq!(c["mean_delta_b_minus_a"]["hrv_ms"], 5.0);
        assert!(c["mean_delta_b_minus_a"]["spo2_pct"].is_null());
        for (interval, end) in [
            (Interval::Monthly, "2026-12-31"),
            (Interval::Weekly, "2027-01-03"),
        ] {
            let report = decode(
                trends(
                    &db,
                    Trends {
                        interval,
                        start: "2026-12-31".into(),
                        end: "2027-01-04".into(),
                        timezone: None,
                    },
                )
                .await
                .unwrap(),
            );
            assert_eq!(report["periods"][0]["end"], end);
            assert_eq!(report["periods"][1]["end"], "2027-01-04");
        }
    }
    #[test]
    fn recording_units() {
        for (v, want) in [
            (0., 0.),
            (0.994, 99.4),
            (1., 100.),
            (96.5, 96.5),
            (100., 100.),
        ] {
            assert_eq!(recorded_pct(&json!(v)), Some(want));
        }
        for v in [V::Null, json!(-5), json!(101)] {
            assert_eq!(recorded_pct(&v), None);
        }
    }
    #[test]
    fn rejects_bad_dates_and_timezone() {
        assert!(zone(Some("Europe/Nonexistent".into())).is_err());
        assert!(bounds("2027-01-02", "2027-01-01").is_err());
        assert!(parse("2027-02-29").is_err());
    }
}
