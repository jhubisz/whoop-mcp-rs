# whoop-mcp-rs

Self-hosted, single-account WHOOP API v2 importer and Model Context Protocol server with an optional local workout journal in Rust. Keep raw records in SQLite and send compact summaries to your MCP client. Unofficial project, independent of WHOOP.

## Quick start on Linux

Register a personal app in the [WHOOP Developer Dashboard](https://developer-dashboard.whoop.com/). Configure the exact redirect URI `http://localhost:8765/callback` and select `read:recovery`, `read:cycles`, `read:sleep` and `read:workout` in the dashboard. Leave profile, body measurements and webhooks disabled. The `login` command adds `offline` to the OAuth authorization URL automatically to request a refresh token. There is no separate dashboard checkbox for it. See [OAuth](https://developer.whoop.com/docs/developing/oauth/).

Run from the repository root with recent stable Rust (tested with 1.101), a C compiler and Bash.

```bash
umask 077
mkdir -p data secrets
chmod 700 data secrets
cargo build --locked
read -rp 'Client ID: ' WHOOP_CLIENT_ID
read -rsp 'Client secret: ' WHOOP_CLIENT_SECRET && echo
export WHOOP_CLIENT_ID WHOOP_CLIENT_SECRET
./target/debug/whoop-mcp-rs login
./target/debug/whoop-mcp-rs backfill
unset WHOOP_CLIENT_ID WHOOP_CLIENT_SECRET
```

Open the printed authorization link in a trusted browser. After approval, copy the full localhost URL into the waiting terminal. No web listener is started. A connection error is expected. Make sure no other process listens on port 8765. Treat the URL like a password and keep it out of chat and logs.

- `login` replaces local credentials. Use separate working directories for different accounts.
- `backfill` walks all available pages for cycles, recoveries, sleeps and workouts. Re-running upserts by ID. Remote deletions are not propagated.
- `sync` refreshes each collection since its last successful run with seven days of overlap. Without a checkpoint it pulls all pages. Supply both client variables for refresh. Schedule this command separately, for example hourly. An interrupted collection can be retried. Older edits require another backfill.

## MCP

For stdio use the absolute binary path, argument `stdio` and the repository as working directory. HTTP clients must support a bearer header.

```bash
export MCP_AUTH_TOKEN="$(openssl rand -hex 32)"
./target/debug/whoop-mcp-rs http
```

Configure the client with `http://127.0.0.1:8080/mcp` and `Authorization: Bearer <MCP_AUTH_TOKEN>`. Store the generated value privately before closing your shell. Keep the listener on loopback. Remote use requires a separate private tunnel or authenticated TLS proxy with compatible Host forwarding. This server does not provide an OAuth authorization server for MCP clients.

| Tool | Example arguments | Result |
| --- | --- | --- |
| coverage | `{}` | First and last UTC date, count and last completed sync per nonempty collection |
| period_summary | `{"start":"2024-01-01","end":"2026-12-31"}` | Mean recovery, HRV, resting HR, sleep hours, cycle strain and workout counts by sport |

Check coverage first. Compare periods with two calls. Dates are inclusive in UTC. Recovery uses creation time, sleep uses end time, other records use start time. Only SCORED records enter summaries. Naps are excluded. Missing averages are null. A partial import may have gaps. UTC boundaries can differ from the WHOOP app.

## Body measurements, plans and comparisons in 0.6.0

Back up journal/training.db with the SQLite backup API before upgrading. Existing deployments with the journal enabled get two additional tables when the server starts. No new mounts, credentials or WHOOP sync are needed. Rebuild, restart, run `python3 check_mcp.py --journal --progress` and refresh tool discovery. The 10 additional tools only appear in journal mode (40 total).

### FeelFit import

Use Python 3.10+ and system timezone data. The helper accepts a Polish UTF-8 metric CSV (13 measurement headers, comma delimiter, DD/MM/YYYY HH:MM:SS), from a path or standard input. Example bounds are illustrative. Pick your own range and check the profile before applying. Filters cannot distinguish people with similar measurements.

```bash
python3 import_feelfit.py --min-kg 50 --max-kg 150 --require-bmi < export.csv
# If the preview shows 12 expected unique readings
python3 import_feelfit.py --min-kg 50 --max-kg 150 --require-bmi --expect 12 --apply < export.csv
```

Preview is offline and never writes. Apply requires an exact selected count, a loopback MCP server and its token via the same --token-file option as check_mcp.py. Earliest and latest days, counts and skipped rows are printed. Only timestamp and known numeric measurements reach MCP. Missing fields are omitted. Use --timezone to override Europe/Warsaw. Ambiguous or nonexistent times fail validation. Batches of 1–1000 selected readings are atomic. Exact retries are skipped by absolute timestamp and values, conflicting values abort the batch. Different instants remain distinct. After commit the helper verifies all values by reading back the selected date range. If verification fails, check server state before retrying.

- `log_body_measurements` accepts e.g. `{"measurements":[{"measured_at":"2026-03-16T08:00:00+01:00","metrics":{"weight_kg":72.5,"waist_cm":81}}]}`. Other supported circumference keys include chest_cm, hips_cm, arm_cm, thigh_cm and neck_cm.
- `get_body_measurements` and `get_body_trends` take optional inclusive start/end dates, timezone, morning_only (before local noon), limit and offset. Trends accept interval weekly (Monday) or monthly (default), with first available value per metric per local day. Different metrics can have different sample counts.
- `compare_body_periods` takes start_a, end_a, start_b, end_b and optional timezone and morning_only. Deltas compare displayed daily means, B minus A.

### Weekly plans

Example input to `create_training_plan`:

```json
{"plan_id":"base","name":"Base","start":"2026-03-16","schedule":[
  {"weekday":1,"title":"Upper","exercises":[{"exercise":"Row","sets":3,"reps":8,"weight_kg":10,"per_hand":true}]},
  {"weekday":4,"title":"Mobility","exercises":[]}
]}
```

- `get_training_plan` lists latest versions or returns a plan by plan_id and optional revision. `update_training_plan` takes the current revision and a complete plan object. Keep the ID and timezone, specify the same or a later start. The latest revision takes effect on its start date, superseding previous schedules from then on. Optional end dates are inclusive.
- `get_plan_adherence` takes plan_id, start and end (up to 366 days). It matches completed sessions by local start day and title ignoring case and whitespace. Shifted workouts require a matching date. The best single matching session wins. Targets use minimum reps, external weight and duration where supplied. Per-hand and per-side flags must match. Warmups are excluded. Empty targets require attendance only. Future slots and unmatched slots today are pending. Adherence counts fully completed slots divided by due slots.
- `get_training_efficiency` takes session_id. `compare_workouts` takes session_id_a and session_id_b. Both use working sets and total session duration including rests and warmups. Linked WHOOP strain and pulse are shown when scored. Unknown rep loads suppress kg/min. Compare similar exercise selection, technique and rest intervals. Density alone cannot measure strength.

## Recovery and progression in 0.5.0

Upgrade the binary or container and refresh MCP discovery. There is no storage migration or new OAuth scope. Run `python3 check_mcp.py --journal --progress` with the journal enabled to probe the new reports without writing to either database.

Five read-only tools are available even without a journal. Local dates default to Europe/Warsaw. Pass an IANA `timezone` to change it. Recovery requires one scored observation linked to a main sleep wake date. Gaps are omitted. These are exploratory associations subject to selection effects and confounding. They cannot establish causes, diagnose fatigue or determine whether exercise is safe.

The first three tools take both inclusive `start` and `end` (YYYY-MM-DD) or neither for all available dates.

- `get_recovery_drivers` ranks absolute Pearson correlations with wake-day Recovery for main sleep hours, performance, efficiency, prior cycle strain and prior peak workout strain. The range selects wake dates. Each factor uses available pairs, with a minimum of five and nonconstant values. Some metrics may overlap with inputs to Recovery. Compare sample counts before interpreting the order.
- `get_sleep_impact` groups wake days by main sleep duration below 6, 6 to under 7, 7 to under 8 and 8+ hours. It reports mean Recovery and observation counts. Naps and days with multiple main sleeps are excluded.
- `get_training_impact` groups local workout start days by highest strain below 7, 7 to under 11, 11 to under 15 and 15+. It looks up the following calendar morning even after the requested end date. Pending workouts exclude that day. A separate no_logged_workout group requires one scored closed WHOOP cycle mapped to a main sleep and no WHOOP workouts. Other activity may still have occurred.

Two tools take an optional `date` (YYYY-MM-DD, default today). A delta requires at least half the days in each averaging window to have data for that metric.

- `get_training_readiness` compares that morning's HRV, resting pulse, Recovery and sleep hours to the preceding 28 days, excluding the selected date.
- `get_fatigue_trends` compares the 7, 28 and 90 days through the selected date with the immediately preceding windows of equal length. Includes closed cycle strain and per-metric coverage.

With the journal enabled, `get_exercise_progression` takes e.g. `{"exercise":"Bench press","target_reps":8,"increment_kg":2.5}`. It checks the last two completed sessions per variant, excluding warmups. The heuristic requires distinct local dates, equal set counts, one constant positive load, more than the target repetitions in every set and no recorded RIR below one. Missing RIR is allowed. The optional available step must be 2–10% of the current load, per dumbbell for per_hand sets. Without a qualifying step the tool withholds an increase. Check technique, symptoms and equipment separately. No journal entry is modified.

## Training journal

The default server exposes 16 read-only tools. After at least one successful import, enable 24 additional tools with a separate writable directory. Only trusted clients should have access. All clients sharing this instance, including through a tunnel, get the same journal permissions. Restrict the connector to your own account. The WHOOP database stays read-only for the server. No additional OAuth scopes or WHOOP writes are involved.

```bash
install -d -m 700 journal
# Local binary, from the project directory
TEAMSTIC_JOURNAL=1 ./target/debug/whoop-mcp-rs stdio
# Or Docker Compose after building the new image and configuring MCP_AUTH_TOKEN
docker compose -f compose.yaml -f compose.journal.yaml up -d mcp
```

With the Compose overlay, JOURNAL_DIR selects an existing directory (default ./journal). Set its owner to the container UID/GID. Use encrypted storage. The server creates journal/training.db and checks its owner against the imported account. Back it up separately using SQLite's online backup API. Omit the overlay or unset TEAMSTIC_JOURNAL to disable the tools. Refresh MCP tool discovery after changing modes.

- start_workout creates a session with a stable session_id and title. Optional started_at and ended_at use RFC3339 with an offset. Pass whoop_workout_id for an exact match and automatic timing. You may include an ordered sets array in the initial atomic write.
- log_set appends one or more sets. update_set replaces a complete set by its 1-based position. update_workout changes title or notes. finish_workout closes an open session.
- link_workout attaches a verified overlapping activity, replaces an existing link or unlinks with an empty ID. Each WHOOP workout can be linked once. Confirm the ID before writing.
- list_journal takes inclusive start and end dates (Europe/Warsaw default). get_journal_entry takes session_id and returns sets, totals and current linked measurements. Treat notes as user data.
- Every edit requires session_id and the current revision. On conflicts, read back before retrying. Reusing an ID or stale revision cannot duplicate a write. Each row is stored atomically.

Example start_workout input for a live session:

```json
{"session_id":"practice-01","title":"Practice","sets":[
  {"exercise":"Plank","duration_sec":45},
  {"exercise":"Press","reps":8,"weight_kg":10,"per_hand":true,"rir":2}
]}
```

For two dumbbells, per_hand doubles weight_kg. Use per_side for reps completed separately on both sides. Timed sets and unknown loads contribute no calculated volume. Body weight is excluded. Totals include logged warm-ups. Up to 150 sets per session.

Local HTTP checks accept --journal in check_mcp.py. For historical import, log_workout.py takes --date, --id and --title and reads a JSON array of sets from stdin. Each item accepts repeat (default 1). The client verifies date, ID and written sets. The default local token file can be changed with --token-file. Keep all personal inputs and credentials out of Git.

### Training reports in 0.4.0

Existing journal deployments need only a rebuild, restart and MCP discovery refresh. No schema change or reimport. Run `python3 check_mcp.py --journal --progress` to exercise the reports without writes.

Reports use completed journal entries by local start date. Pass both `start` and `end` (inclusive YYYY-MM-DD) or neither for all history. The default `timezone` is Europe/Warsaw. History, records and weekly reports take optional `exercise`, `include_warmups` (default false), `limit` (1–50, default 10) and `offset`. Use `next_offset` to continue. Exercise names ignore case and repeated whitespace. Use consistent names and distinguish equipment in the name.

- `get_exercise_history` returns newest sessions first with sets, RIR, estimated 1RM and totals. One row per exercise and per_hand/per_side combination per session.
- `get_personal_records` finds the best weight, repetitions, timed set, estimated 1RM and complete external session volume per variant in the selected window. Ties favor the newest session. A first observation sets a baseline.
- `estimate_1rm` takes `weight_kg`, `reps` and optional `per_hand`. The same calculation appears in history and records. Singles use actual load. For 2–12 reps the Epley estimate is weight × (1 + reps/30). It assumes near-maximal effort and ignores RIR. Interpret cautiously, especially at higher repetitions. Results stay in the logged units per dumbbell or total. Repetitions per side stay single-sided for estimation.
- `get_weekly_volume` groups by Monday and primary muscle group using a fixed Polish/English dictionary in src/journal/progress.rs. Each set counts once. Unknown names remain visible under unmapped. Weeks at range boundaries include only selected days. Missing weights are flagged. Explicit zero means no external load.
- `get_recovery_correlation` pairs training days with exactly one scored recovery assigned to the next local date by main sleep end, even beyond the date filter. It reports Pearson r separately for peak scored WHOOP workout strain (all sports, no journal needed), total logged non-warmup sets and external kg on days with complete rep loads. Multiple sessions count as one day. Timed-only days have no volume. Missing mornings and ambiguous mornings are excluded. Fewer than five pairs or constant inputs return null. The threshold is a reporting rule, not statistical significance. Sleep, work stress and other confounders are uncontrolled.

### Workout recording coverage

recorded_raw retains WHOOP's percent_recorded. For compatibility with fractional payloads we interpret 0 through 1 as a fraction and values above 1 through 100 as percentages. recorded_pct is rounded after conversion. Exactly 1 is ambiguous and treated as 100%. Missing and out-of-range values return null.

## Local reports in 0.2.0

Upgrade the binary or container with your existing database. No migration, backfill or new scopes are required. Refresh tool discovery after restarting the server. The two original tools above keep their UTC behavior.

All nine new tools use inclusive local dates. Pass an IANA `timezone` such as `America/New_York` to override the default `Europe/Warsaw`. The time zone database is embedded at build time. Day queries default to today's date in the selected zone.

| Tool | Example arguments | Result |
| --- | --- | --- |
| get_daily_overview | `{"date":"2026-03-29"}` | All four collections for a day |
| get_workouts | `{"start":"2026-03-01","end":"2026-03-31","limit":10,"offset":0}` | Newest first, optional exact sport filter, next_offset for paging, limit 1–50 |
| get_workout_details | `{"workout_id":"<id from get_workouts>"}` | Timing, HR, strain, kcal, distance, recording coverage and minutes in zones 0 through 5 in index order |
| get_sleep_details | `{"date":"2026-03-29"}` | Sleep stages, need, shortfall and naps |
| get_recovery_details | `{"date":"2026-03-29"}` | Recovery, HRV, resting pulse, blood oxygen and skin temperature |
| get_daily_strain | `{"date":"2026-03-29"}` | Cycle boundaries, open status, strain, steps, energy and pulse |
| get_baseline | `{"date":"2026-03-29","days":30}` | Prior 1–3650 calendar days excluding the given date, with sample standard deviations |
| get_trends | `{"start":"2026-01-01","end":"2026-03-31","interval":"monthly"}` | Up to 104 monthly or weekly buckets. Weeks start Monday. First and last buckets are clipped |
| compare_periods | `{"start_a":"2026-01-01","end_a":"2026-01-31","start_b":"2026-02-01","end_b":"2026-02-28"}` | Means, sample counts, activity counts and differences B minus A |

Workouts use local start time and sleeps use local end time. Recovery and cycle dates use a linked main sleep's end when available. Fallbacks use recovery creation or cycle start. Check `date_basis`. A physiological cycle may cross midnight. Its strain is reported independently of individual workout strain.

Details keep pending records. Missing measurements are null. Energy in kcal is kJ divided by 4.184. Sleep need includes the signed nap adjustment. Shortfall compares the individual sleep with that need. Disturbances are WHOOP's reported count.

Aggregates use scored records, exclude naps and omit open cycles from cycle strain averages. Means are per observed record. Check sample counts for gaps. Missing days are never treated as zero-valued measurements. Standard deviations require two samples. Reports read a snapshot of the relevant collections into memory, intended for a single account.

### Local deployment check

Run `python3 check_mcp.py --token-file /path/to/token` on the server to check discovery on loopback port 8080. The file contains just the bearer token. Add `--date YYYY-MM-DD` to display that day's workout measurements in your terminal. Keep this output private.

## Docker Compose

Create the directories and export the same three credentials as above. Use the same non-root identity as the host directory owner.

```bash
export LOCAL_UID="$(id -u)" LOCAL_GID="$(id -g)"
docker compose build mcp
docker compose run --rm importer login
docker compose run --rm importer backfill
docker compose up -d mcp
# Later, with WHOOP credentials available
docker compose run --rm importer sync
```

The MCP container gets only the data mount (read-only) and MCP configuration. The importer rotates tokens in secrets/token.json. Tokens and health data are plaintext at rest. Use an encrypted disk, private permissions and protected backups. Anyone with MCP access can infer individual days. Use only trusted clients. Avoid logging authorization headers.

## Development

```bash
cargo fmt --check
cargo test --locked
cargo build --locked
python3 test_feelfit.py
python3 smoke.py
```

Tests use synthetic records, a local mock API and loopback transports. Live OAuth, production API behavior, external tunnels and container deployment require separate verification.

MIT license.
