//! On-demand reports for completed sessions. No persisted aggregates.
use super::*;
use chrono::{Datelike, NaiveDate as Date};
use chrono_tz::Tz;
use std::collections::BTreeMap;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Period {
    /// Inclusive local dates, YYYY-MM-DD. Omit both for all history.
    start: Option<String>,
    end: Option<String>,
    /// IANA name, default Europe/Warsaw.
    timezone: Option<String>,
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Query {
    #[serde(flatten)]
    period: Period,
    /// Exact logged name ignoring case and whitespace. Omit to list all exercises.
    exercise: Option<String>,
    /// Include warmup sets (default false).
    include_warmups: Option<bool>,
    /// Page size, default 10, maximum 50.
    limit: Option<usize>,
    offset: Option<usize>,
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Estimate {
    /// Total weight or one dumbbell when per_hand is true.
    weight_kg: f64,
    /// Completed repetitions (per side for unilateral movements), 1 to 12.
    reps: u32,
    per_hand: Option<bool>,
}
fn round(n: f64) -> f64 {
    (n * 100.).round() / 100.
}
fn key(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
fn estimate(w: f64, n: u32) -> Option<f64> {
    if !(1..=12).contains(&n) || w <= 0. || w > 5000. {
        return None;
    }
    Some(round(if n == 1 { w } else { w * (1. + n as f64 / 30.) }))
}
impl Set {
    fn volume(&self) -> Option<f64> {
        Some(
            self.weight_kg?
                * self.reps? as f64
                * if self.per_hand == Some(true) { 2. } else { 1. }
                * if self.per_side == Some(true) { 2. } else { 1. },
        )
    }
    fn max_estimate(&self) -> Option<f64> {
        estimate(self.weight_kg?, self.reps?)
    }
}
#[derive(Default)]
struct Total {
    sets: usize,
    reps: u64,
    seconds: u64,
    kg: f64,
    known: usize,
    missing: usize,
}
impl Total {
    fn add(&mut self, s: &Set) {
        self.sets += 1;
        self.seconds += u64::from(s.duration_sec.unwrap_or(0));
        self.reps += u64::from(s.reps.unwrap_or(0)) * if s.per_side == Some(true) { 2 } else { 1 };
        if let Some(v) = s.volume() {
            self.kg += v;
            self.known += 1
        } else if s.reps.is_some() {
            self.missing += 1
        }
    }
    fn report(&self) -> Value {
        json!({"sets":self.sets,"reps":self.reps,"duration_sec":self.seconds,"external_volume_kg":(self.known>0).then(||round(self.kg)),"sets_missing_weight":self.missing})
    }
}
struct Data {
    tz: Tz,
    start: Date,
    end: Date,
    entries: Vec<(Date, Entry)>,
}
impl Period {
    async fn data(self, server: &Whoop) -> Result<Data, String> {
        let tz = analytics::zone(self.timezone)?;
        let (start, end) = match (self.start, self.end) {
            (Some(a), Some(b)) => analytics::bounds(&a, &b)?,
            (None, None) => (Date::MIN, Date::MAX),
            _ => return Err("Specify both start and end or neither".into()),
        };
        let rows:Vec<String>=sqlx::query_scalar("SELECT body FROM workouts WHERE json_extract(body,'$.ended_at') IS NOT NULL ORDER BY julianday(started) DESC, session_id DESC")
            .fetch_all(server.log_db()?).await.map_err(|_|DB_ERROR)?;
        let mut entries = vec![];
        for body in rows {
            let e: Entry = serde_json::from_str(&body).map_err(|_| DB_ERROR)?;
            let d = stamp(&e.started_at)?.with_timezone(&tz).date_naive();
            if (start..=end).contains(&d) {
                entries.push((d, e))
            }
        }
        Ok(Data {
            tz,
            start,
            end,
            entries,
        })
    }
}
impl Query {
    fn page(&self, rows: Vec<Value>, tz: Tz) -> Reply {
        let n = self.limit.unwrap_or(10);
        if !(1..=50).contains(&n) {
            return Err("limit must be 1..50".into());
        }
        let offset = self.offset.unwrap_or(0);
        let total = rows.len();
        let next = offset.saturating_add(n);
        Ok(json!({"timezone":tz.name(),"total":total,"next_offset":(next<total).then_some(next),"items":rows.into_iter().skip(offset).take(n).collect::<Vec<_>>()}).to_string())
    }
    fn matches(&self, s: &Set) -> bool {
        (self.include_warmups == Some(true) || s.warmup != Some(true))
            && self
                .exercise
                .as_ref()
                .is_none_or(|x| key(x) == key(&s.exercise))
    }
    async fn load(&mut self, server: &Whoop) -> Result<Data, String> {
        let p = &mut self.period;
        Period {
            start: p.start.take(),
            end: p.end.take(),
            timezone: p.timezone.take(),
        }
        .data(server)
        .await
    }
}
// Keep variants separate so a per-hand weight cannot compete with a total.
type Variant = (String, bool, bool);
fn groups<'a>(e: &'a Entry, p: &Query) -> BTreeMap<Variant, Vec<&'a Set>> {
    let mut groups = BTreeMap::<Variant, Vec<&Set>>::new();
    for s in e.sets.iter().filter(|s| p.matches(s)) {
        groups
            .entry((
                key(&s.exercise),
                s.per_hand == Some(true),
                s.per_side == Some(true),
            ))
            .or_default()
            .push(s);
    }
    groups
}
#[derive(Default)]
struct Best(BTreeMap<&'static str, Value>);
impl Best {
    fn consider(
        &mut self,
        name: &'static str,
        x: Option<f64>,
        e: &Entry,
        d: Date,
        s: Option<&Set>,
    ) {
        if let Some(v) = x
            && self
                .0
                .get(name)
                .is_none_or(|r| r["value"].as_f64().unwrap_or_default() < v)
        {
            let mut item = json!({"value":v,"date":d.to_string(),"session_id":e.session_id});
            if let Some(set) = s {
                item["weight_kg"] = json!(set.weight_kg);
                item["reps"] = json!(set.reps);
            }
            self.0.insert(name, item);
        }
    }
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Progression {
    /// Exact logged exercise name, ignoring case and whitespace.
    exercise: String,
    /// Planned repetitions per set, per side where applicable.
    target_reps: u32,
    /// Smallest available increase in logged kg, per dumbbell if per_hand.
    increment_kg: Option<f64>,
    timezone: Option<String>,
}
fn progression(data: &Data, p: &Progression) -> Value {
    let name = key(&p.exercise);
    let mut variants = BTreeMap::<(bool, bool), Vec<(Date, Vec<&Set>)>>::new();
    for (date, e) in &data.entries {
        let mut session = BTreeMap::<_, Vec<_>>::new();
        for s in &e.sets {
            if s.warmup != Some(true) && key(&s.exercise) == name {
                session
                    .entry((s.per_hand == Some(true), s.per_side == Some(true)))
                    .or_default()
                    .push(s);
            }
        }
        for (k, v) in session {
            let history = variants.entry(k).or_default();
            if history.len() < 2 {
                history.push((*date, v))
            }
        }
    }
    let mut reports = vec![];
    for ((hand, side), history) in variants {
        let (date, latest) = &history[0];
        let kg = latest[0].weight_kg;
        let mut next = None;
        let mut action = "hold";
        let reason = if history.len() < 2 || *date == history[1].0 {
            "need_two_distinct_training_days"
        } else if history[1].1.len() != latest.len() {
            "set_count_changed"
        } else if let Some(w) = kg.filter(|x| *x > 0.) {
            let mut sets = history.iter().flat_map(|(_, sets)| sets);
            if sets.clone().any(|s| s.weight_kg != kg || s.reps.is_none()) {
                "mixed_or_missing_load_or_reps"
            } else if sets.clone().any(|s| s.reps <= Some(p.target_reps)) {
                "target_not_exceeded_in_every_set"
            } else if sets.any(|s| s.rir.is_some_and(|r| r < 1.)) {
                "low_logged_reserve"
            } else if let Some(step) = p.increment_kg {
                if !(0.02..=0.1).contains(&(step / w)) || w + step > 5000. {
                    "step_outside_range"
                } else {
                    next = Some(round(w + step));
                    action = "consider_increase";
                    "two_consistent_sessions"
                }
            } else {
                "provide_available_increment_kg"
            }
        } else {
            "no_positive_external_load"
        };
        let sessions=history.iter().map(|(d,sets)|json!({"date":d.to_string(),"sets":sets.iter().map(|s|json!({"kg":s.weight_kg,"reps":s.reps,"rir":s.rir})).collect::<Vec<_>>()})).collect::<Vec<_>>();
        reports.push(json!({"per_hand":hand,"per_side":side,"sessions":sessions,"action":action,"reason":reason,"suggested_kg":next}));
    }
    json!({"exercise":name,"target_reps":p.target_reps,"timezone":data.tz.name(),"variants":reports,"note":"Heuristic only. Check technique, symptoms and available equipment before changing weight."})
}

#[tool_router(router=progress_router,vis="pub(crate)")]
impl Whoop {
    #[tool(
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Compare the last two completed sessions per exercise variant against a planned rep target. Optional equipment step in logged kg. Conservative heuristic, no changes to journal."
    )]
    async fn get_exercise_progression(&self, Parameters(p): Parameters<Progression>) -> Reply {
        if !valid_text(&p.exercise, 120)
            || !(1..=100000).contains(&p.target_reps)
            || p.increment_kg.is_some_and(|x| !(0.01..=5000.).contains(&x))
        {
            return Err(
                "Supply a valid exercise, positive target reps and optional positive kg step"
                    .into(),
            );
        }
        let data = Period {
            start: None,
            end: None,
            timezone: p.timezone.clone(),
        }
        .data(self)
        .await?;
        Ok(progression(&data, &p).to_string())
    }

    #[tool(
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Completed exercise history newest first, one row per session and variant. Epley estimates in logged kg (per dumbbell if per_hand). Optional inclusive local dates. Excludes warmups by default."
    )]
    async fn get_exercise_history(&self, Parameters(mut p): Parameters<Query>) -> Reply {
        let data = p.load(self).await?;
        let mut rows = vec![];
        for (d, e) in &data.entries {
            for ((exercise, hand, side), sets) in groups(e, &p) {
                let mut t = Total::default();
                let mut details = vec![];
                for s in sets {
                    t.add(s);
                    details.push(json!({"kg":s.weight_kg,"reps":s.reps,"duration_sec":s.duration_sec,"rir":s.rir,"warmup":s.warmup==Some(true),"estimated_1rm_kg":s.max_estimate()}));
                }
                rows.push(json!({"date":d.to_string(),"session_id":e.session_id,"exercise":exercise,"per_hand":hand,"per_side":side,"sets":details,"total":t.report()}));
            }
        }
        p.page(rows, data.tz)
    }
    #[tool(
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Best logged weight, reps, timed set, estimated 1RM and session volume per exercise variant. All completed history or inclusive date range. No warmups by default. Per_hand records use one dumbbell except volume."
    )]
    async fn get_personal_records(&self, Parameters(mut p): Parameters<Query>) -> Reply {
        let data = p.load(self).await?;
        let mut records = BTreeMap::<Variant, Best>::new();
        for (d, e) in &data.entries {
            for (k, sets) in groups(e, &p) {
                let best = records.entry(k).or_default();
                let mut t = Total::default();
                for s in sets {
                    t.add(s);
                    best.consider("weight_kg", s.weight_kg.filter(|x| *x > 0.), e, *d, Some(s));
                    best.consider("reps", s.reps.map(f64::from), e, *d, Some(s));
                    best.consider(
                        "duration_sec",
                        s.duration_sec.map(f64::from),
                        e,
                        *d,
                        Some(s),
                    );
                    best.consider("estimated_1rm_kg", s.max_estimate(), e, *d, Some(s));
                }
                if t.kg > 0. && t.missing == 0 {
                    best.consider("session_volume_kg", Some(round(t.kg)), e, *d, None)
                }
            }
        }
        p.page(records.into_iter().map(|((exercise,hand,side),b)|json!({"exercise":exercise,"per_hand":hand,"per_side":side,"records":b.0})).collect(),data.tz)
    }
    #[tool(
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Estimate a single set's 1RM in logged kg using Epley, 1–12 reps near failure. Per_hand gives kg per dumbbell. Estimate only."
    )]
    async fn estimate_1rm(&self, Parameters(p): Parameters<Estimate>) -> Reply {
        let x = estimate(p.weight_kg, p.reps).ok_or("Use positive kg up to 5000 and 1–12 reps")?;
        Ok(json!({"estimated_1rm_kg":x,"per_hand":p.per_hand.unwrap_or(false),"method":"Epley, single rep uses actual weight","assumption":"near failure, no RIR adjustment"}).to_string())
    }
    #[tool(
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Weekly working sets, reps and external kg by primary muscle group. Monday start, completed sessions only. Optional exercise filter. Unknown exercises listed separately. Page newest weeks first."
    )]
    async fn get_weekly_volume(&self, Parameters(mut p): Parameters<Query>) -> Reply {
        let data = p.load(self).await?;
        let mut weeks = BTreeMap::<Date, Week>::new();
        for (d, e) in &data.entries {
            let monday = d
                .checked_sub_days(chrono::Days::new(d.weekday().num_days_from_monday().into()))
                .ok_or("Date out of range")?;
            for s in e.sets.iter().filter(|s| p.matches(s)) {
                let week = weeks.entry(monday).or_default();
                let name = key(&s.exercise);
                let group = muscle(&name);
                if group == "unmapped" {
                    week.unmapped.insert(name);
                }
                week.total.add(s);
                week.groups.entry(group).or_default().add(s);
            }
        }
        let rows=weeks.into_iter().rev().map(|(m,w)|json!({"week_start":m.to_string(),"total":w.total.report(),"groups":w.groups.into_iter().map(|(g,t)|(g,t.report())).collect::<BTreeMap<_,_>>(),"unmapped":w.unmapped})).collect();
        p.page(rows, data.tz)
    }
    #[tool(
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Pearson r with next calendar morning WHOOP recovery. Separate daily peak workout strain, logged work sets and complete external volume. Optional inclusive training dates. Requires 5 valid pairs and variation. Association only."
    )]
    async fn get_recovery_correlation(&self, Parameters(p): Parameters<Period>) -> Reply {
        let data = p.data(self).await?;
        let days = analytics::training_days(&self.db, data.tz).await?;
        let mut training = BTreeMap::<Date, Total>::new();
        for (d, e) in data.entries {
            for s in e.sets.iter().filter(|s| s.warmup != Some(true)) {
                training.entry(d).or_default().add(s);
            }
        }
        let mut strain = Pairs::default();
        let mut sets = Pairs::default();
        let mut volume = Pairs::default();
        let morning = |d: Date| -> Option<f64> {
            match days.get(&d.succ_opt()?)?.recoveries.as_slice() {
                [value] => Some(*value),
                _ => None,
            }
        };
        for (&d, day) in &days {
            if (data.start..=data.end).contains(&d)
                && let Some(x) = day.peak_strain
            {
                strain.add(x, morning(d));
            }
        }
        let mut incomplete = 0;
        for (d, t) in training {
            sets.add(t.sets as f64, morning(d));
            if t.known > 0 && t.missing == 0 {
                volume.add(t.kg, morning(d))
            } else {
                incomplete += 1
            }
        }
        Ok(json!({"timezone":data.tz.name(),"outcome":"next local day recovery_pct, unique scored main sleep","peak_workout_strain":strain.report(),"work_sets":sets.report(),"external_volume_kg":volume.report(),"days_without_complete_volume":incomplete,"minimum_pairs":5,"interpretation":"observational, no causal inference"}).to_string())
    }
}
#[derive(Default)]
struct Week {
    total: Total,
    groups: BTreeMap<&'static str, Total>,
    unmapped: std::collections::BTreeSet<String>,
}
fn muscle(name: &str) -> &'static str {
    match name {
        "przysiady"
        | "przysiady ze sztangą"
        | "przysiady z hantlami"
        | "przysiady ze sztangielkami"
        | "przysiady bułgarskie"
        | "bułgary"
        | "wykroki"
        | "squat"
        | "back squat"
        | "dumbbell squat"
        | "bulgarian split squat"
        | "leg press" => "quads",
        "martwy ciąg rumuński"
        | "rumuński martwy ciąg"
        | "rdl"
        | "romanian deadlift"
        | "leg curl" => "hamstrings",
        "hip thrust" | "glute bridge" => "glutes",
        "wspięcia na palce" | "calf raise" => "calves",
        "wyciskanie hantli siedząc"
        | "wyciskanie na barki"
        | "wyciskanie żołnierskie"
        | "unoszenie hantli bokiem"
        | "wznosy bokiem"
        | "ohp"
        | "overhead press"
        | "shoulder press"
        | "lateral raise" => "shoulders",
        "wyciskanie sztangi leżąc"
        | "wyciskanie sztangi na ławce płaskiej"
        | "wyciskanie hantli leżąc"
        | "pompki"
        | "rozpiętki"
        | "bench press"
        | "incline bench press"
        | "push-up" => "chest",
        "wiosłowanie"
        | "wiosłowanie sztangą"
        | "wiosłowanie hantlem"
        | "ściąganie drążka wyciągu górnego"
        | "podciąganie"
        | "pull-up"
        | "lat pulldown"
        | "barbell row" => "back",
        "uginanie ramion z hantlami"
        | "uginanie ramion ze sztangą"
        | "uginanie młotkowe"
        | "curl"
        | "biceps curl"
        | "hammer curl" => "biceps",
        "prostowanie ramion na wyciągu"
        | "wyciskanie francuskie"
        | "triceps pushdown"
        | "skull crusher" => "triceps",
        "plank" | "deska" | "brzuszki" | "crunch" => "core",
        "skakanka" | "jump rope" => "cardio",
        _ => "unmapped",
    }
}
use analytics::Pairs;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn estimate_limits() {
        assert_eq!(estimate(75., 1), Some(75.));
        assert_eq!(estimate(50., 6), Some(60.));
        assert_eq!(estimate(50., 13), None);
        assert_eq!(estimate(0., 6), None);
    }
    #[test]
    fn weights_are_not_reps() {
        let set: Set = serde_json::from_value(
            json!({"exercise":"split","reps":8,"weight_kg":10,"per_side":true,"per_hand":true}),
        )
        .unwrap();
        let mut t = Total::default();
        t.add(&set);
        assert_eq!(t.reps, 16);
        assert_eq!(t.kg, 320.);
        assert_eq!(set.max_estimate(), Some(12.67));
    }
}
