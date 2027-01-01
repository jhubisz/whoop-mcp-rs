# whoop-mcp-rs

Self-hosted, single-account WHOOP API v2 importer and read-only Model Context Protocol server in Rust. Keep raw records in SQLite and send compact summaries to your MCP client. Unofficial project, independent of WHOOP.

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
python3 smoke.py
```

Tests use synthetic records, a local mock API and loopback transports. Live OAuth, production API behavior, external tunnels and container deployment require separate verification.

MIT license.
