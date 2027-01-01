//! Observational summaries. Dates refer to local wake days unless stated otherwise.
use super::*;
use crate::Whoop;
use rmcp::{handler::server::wrapper::Parameters, tool, tool_router};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Window {
    /// Inclusive YYYY-MM-DD. Supply both dates or omit both for all available data.
    start: Option<String>,
    end: Option<String>,
    /// IANA time zone, default Europe/Warsaw.
    timezone: Option<String>,
}
type Calendar = BTreeMap<Date, Daily>;
#[derive(Default)]
struct Daily {
    recovery: Vec<[Option<f64>; 3]>,
    sleep: Vec<[Option<f64>; 3]>,
    cycles: Vec<f64>,
    workouts: Vec<Option<f64>>,
}
fn single<T: Copy>(v: &[T]) -> Option<T> {
    match v {
        [x] => Some(*x),
        _ => None,
    }
}
impl Daily {
    fn morning(&self) -> [Option<f64>; 3] {
        single(&self.recovery).unwrap_or_default()
    }
    fn night(&self) -> [Option<f64>; 3] {
        single(&self.sleep).unwrap_or_default()
    }
    fn peak(&self) -> Option<f64> {
        if self.workouts.iter().any(Option::is_none) {
            return None;
        }
        self.workouts.iter().flatten().copied().reduce(f64::max)
    }
    fn band(&self) -> Option<&'static str> {
        if self.workouts.is_empty() {
            return single(&self.cycles).map(|_| "no_logged_workout");
        }
        let x = self.peak()?;
        Some(if x < 7. {
            "under_7"
        } else if x < 11. {
            "7_to_under_11"
        } else if x < 15. {
            "11_to_under_15"
        } else {
            "15_plus"
        })
    }
}
async fn calendar(db: &SqlitePool, tz: Tz) -> Result<Calendar> {
    let mut days = Calendar::new();
    for r in load(db, tz, None).await? {
        let d = days.entry(r.date).or_default();
        let s = r.score();
        let pct = |k: &str| s[k].as_f64().filter(|x| (0.0..=100.).contains(x));
        let strain = s["strain"].as_f64().filter(|x| (0.0..=21.).contains(x));
        match r.kind.as_str() {
            "sleep" if r.raw["nap"] == false => d.sleep.push([
                r.sleep_ms().filter(|x| *x > 0.).map(|x| x / 3600000.),
                pct("sleep_performance_percentage"),
                pct("sleep_efficiency_percentage"),
            ]),
            "recovery" if r.basis == "main_sleep_end" && !s.is_null() => d.recovery.push([
                pct("recovery_score"),
                s["hrv_rmssd_milli"].as_f64(),
                s["resting_heart_rate"].as_f64(),
            ]),
            "cycle" if r.basis == "main_sleep_end" && !r.raw["end"].is_null() => {
                if let Some(x) = strain {
                    d.cycles.push(x)
                }
            }
            "workout" => d.workouts.push(strain),
            _ => {}
        }
    }
    Ok(days)
}
struct Sample {
    days: Calendar,
    from: Date,
    to: Date,
    tz: Tz,
}
impl Window {
    async fn sample(self, server: &Whoop) -> Result<Sample> {
        let tz = zone(self.timezone)?;
        let (from, to) = match (self.start, self.end) {
            (Some(a), Some(b)) => bounds(&a, &b)?,
            (None, None) => (Date::MIN, Date::MAX),
            _ => return Err("Specify both dates or neither".into()),
        };
        Ok(Sample {
            days: calendar(&server.db, tz).await?,
            from,
            to,
            tz,
        })
    }
}
fn mean(v: &[f64]) -> Option<f64> {
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}
fn sleep_band(h: f64) -> &'static str {
    if h < 6. {
        "under_6h"
    } else if h < 7. {
        "6_to_under_7h"
    } else if h < 8. {
        "7_to_under_8h"
    } else {
        "8h_plus"
    }
}
impl Sample {
    fn impact(&self, training: bool) -> V {
        let mut bins = BTreeMap::<&str, Vec<f64>>::new();
        let mut missing = 0;
        let mut unclassified = 0;
        for (&date, d) in self.days.range(self.from..=self.to) {
            let (band, y) = if training {
                (
                    d.band(),
                    date.succ_opt()
                        .and_then(|next| self.days.get(&next))
                        .and_then(|m| m.morning()[0]),
                )
            } else {
                (d.night()[0].map(sleep_band), d.morning()[0])
            };
            if let Some(b) = band {
                if let Some(x) = y {
                    bins.entry(b).or_default().push(x)
                } else {
                    missing += 1
                }
            } else {
                unclassified += 1
            }
        }
        let groups = bins
            .into_iter()
            .map(|(k, v)| {
                (
                    k,
                    json!({"pairs":v.len(),"mean_recovery_pct":mean(&v).map(rounded)}),
                )
            })
            .collect::<BTreeMap<_, _>>();
        json!({"timezone":self.tz.name(),"groups":groups,"excluded_missing_recovery":missing,"unclassified_observed_days":unclassified,
            "basis":if training{"local workout start day, highest strain vs next wake day. No logged workout requires a scored closed cycle and does not prove rest"}else{"main sleep hours vs same wake day"},"interpretation":"observational"})
    }
    fn drivers(&self) -> V {
        let mut factors = BTreeMap::<&str, Pairs>::new();
        for (&date, d) in self.days.range(self.from..=self.to) {
            let [hours, performance, efficiency] = d.night();
            let prev = date.pred_opt().and_then(|x| self.days.get(&x));
            for (name, value) in [
                ("sleep_h", hours),
                ("sleep_performance_pct", performance),
                ("sleep_efficiency_pct", efficiency),
                ("prior_cycle_strain", prev.and_then(|x| single(&x.cycles))),
                ("prior_peak_workout_strain", prev.and_then(Daily::peak)),
            ] {
                let p = factors.entry(name).or_default();
                if let Some(x) = value {
                    p.add(x, d.morning()[0]);
                }
            }
        }
        let mut rows = factors
            .into_iter()
            .map(|(name, p)| {
                let mut v = p.report();
                v["factor"] = json!(name);
                v
            })
            .collect::<Vec<_>>();
        let rank = |v: &V| v["pearson_r"].as_f64().map(f64::abs).unwrap_or(-1.);
        rows.sort_by(|a, b| rank(b).total_cmp(&rank(a)));
        json!({"timezone":self.tz.name(),"outcome":"wake date recovery_pct","factors":rows,"interpretation":"unadjusted correlations, different samples, no causal ranking"})
    }
}
const KEYS: [&str; 5] = [
    "recovery_pct",
    "hrv_ms",
    "rhr_bpm",
    "sleep_h",
    "cycle_strain",
];
fn values(d: &Daily) -> [Option<f64>; 5] {
    let [r, h, b] = d.morning();
    [r, h, b, d.night()[0], single(&d.cycles)]
}
fn stats(days: &Calendar, end: Date, n: u64) -> Result<[Vec<f64>; 5]> {
    let start = end
        .checked_sub_days(Days::new(n - 1))
        .ok_or("Date out of range")?;
    let mut data: [Vec<f64>; 5] = Default::default();
    for (_, d) in days.range(start..=end) {
        for (v, x) in data.iter_mut().zip(values(d)) {
            v.extend(x)
        }
    }
    Ok(data)
}
fn compare(days: &Calendar, date: Date, n: Option<u64>) -> Result<V> {
    let count = n.unwrap_or(28);
    let today = days.get(&date).map(values).unwrap_or_default();
    let end = if n.is_some() {
        date
    } else {
        date.pred_opt().ok_or("Date out of range")?
    };
    let prior_end = end
        .checked_sub_days(Days::new(count))
        .ok_or("Date out of range")?;
    let prior = stats(days, prior_end, count)?;
    let recent = stats(days, end, count)?;
    let mut out = json!({});
    for (i, key) in KEYS.iter().enumerate() {
        let (current, base) = if n.is_some() {
            (&recent[i], &prior[i])
        } else {
            if i == 4 {
                continue;
            }
            (&recent[i], &recent[i])
        };
        let x = if n.is_some() { mean(current) } else { today[i] };
        let y = mean(base);
        let sufficient = base.len() * 2 >= count as usize
            && (n.is_none() || current.len() * 2 >= count as usize);
        out[key] = json!({"value":x.map(rounded),"observations":if n.is_some(){current.len()}else{usize::from(x.is_some())},"baseline_mean":y.map(rounded),"baseline_n":base.len(),
        "delta":x.zip(y).filter(|_|sufficient).map(|(a,b)|rounded(a-b))});
    }
    Ok(out)
}
#[tool_router(router=insights_router,vis="pub(crate)")]
impl Whoop {
    #[tool(
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Rank unadjusted Pearson correlations with recovery by wake date. Main sleep and prior-day strain. Min 5 pairs. Observational only."
    )]
    async fn get_recovery_drivers(&self, Parameters(p): Parameters<Window>) -> Result<String> {
        Ok(p.sample(self).await?.drivers().to_string())
    }
    #[tool(
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Mean recovery by main sleep duration on the same wake date. Excludes naps and ambiguous nights. Observational only."
    )]
    async fn get_sleep_impact(&self, Parameters(p): Parameters<Window>) -> Result<String> {
        Ok(p.sample(self).await?.impact(false).to_string())
    }
    #[tool(
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Mean next-morning recovery by peak workout strain on local training dates. No logged workout is not proof of rest."
    )]
    async fn get_training_impact(&self, Parameters(p): Parameters<Window>) -> Result<String> {
        Ok(p.sample(self).await?.impact(true).to_string())
    }
    #[tool(
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Morning recovery, HRV, resting pulse and sleep vs prior 28 local days. Descriptive only, no clearance or prescription."
    )]
    async fn get_training_readiness(&self, Parameters(p): Parameters<Day>) -> Result<String> {
        let tz = zone(p.timezone)?;
        let date = day(p.date, tz)?;
        let days = calendar(&self.db, tz).await?;
        Ok(json!({"date":date.to_string(),"timezone":tz.name(),"baseline_days":28,"metrics":compare(&days,date,None)?}).to_string())
    }
    #[tool(
        annotations(read_only_hint = true, open_world_hint = false),
        description = "7, 28 and 90 calendar day means through date vs preceding equal windows. Includes sample counts. No fatigue diagnosis."
    )]
    async fn get_fatigue_trends(&self, Parameters(p): Parameters<Day>) -> Result<String> {
        let tz = zone(p.timezone)?;
        let date = day(p.date, tz)?;
        let days = calendar(&self.db, tz).await?;
        let mut windows = json!({});
        for n in [7, 28, 90] {
            windows[n.to_string()] = compare(&days, date, Some(n))?;
        }
        Ok(json!({"through":date.to_string(),"timezone":tz.name(),"windows":windows}).to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bands_respect_boundaries_and_pending_scores() {
        assert_eq!(sleep_band(5.99), "under_6h");
        assert_eq!(sleep_band(6.), "6_to_under_7h");
        assert_eq!(sleep_band(8.), "8h_plus");
        let mut d = Daily::default();
        assert_eq!(d.band(), None);
        d.cycles.push(6.);
        assert_eq!(d.band(), Some("no_logged_workout"));
        d.workouts.extend([Some(8.), Some(15.)]);
        assert_eq!(d.band(), Some("15_plus"));
        d.workouts.push(None);
        assert_eq!(d.band(), None);
    }
    #[test]
    fn sparse_and_duplicate_mornings() {
        let date = parse("2026-03-29").unwrap();
        let mut days = Calendar::new();
        let d = days.entry(date).or_default();
        d.recovery.push([Some(92.), None, None]);
        let result = compare(&days, date, None).unwrap();
        assert_eq!(result["recovery_pct"]["value"], 92.);
        assert_eq!(result["recovery_pct"]["baseline_n"], 0);
        assert!(result["recovery_pct"]["delta"].is_null());
        days.get_mut(&date)
            .unwrap()
            .recovery
            .push([Some(81.), None, None]);
        assert!(days[&date].morning()[0].is_none());
    }
    #[test]
    fn windows_are_disjoint() {
        let mut days = Calendar::new();
        let date = parse("2026-03-30").unwrap();
        for i in 0..=180 {
            let d = date.checked_sub_days(Days::new(i)).unwrap();
            days.entry(d).or_default().recovery.push([
                Some(if i == 0 { 80. } else { 50. }),
                None,
                None,
            ]);
        }
        let m = compare(&days, date, None).unwrap();
        assert_eq!(m["recovery_pct"]["delta"], 30.);
        for n in [7, 28, 90] {
            let v = compare(&days, date, Some(n)).unwrap();
            assert_eq!(v["recovery_pct"]["baseline_mean"], 50.);
            assert_eq!(v["recovery_pct"]["delta"], rounded(30. / n as f64));
        }
    }
}
