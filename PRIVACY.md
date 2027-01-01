# Privacy policy for whoop-mcp-rs

Effective 1 January 2027

This policy covers the self-hosted, single-account version of whoop-mcp-rs. The person running the instance controls its storage and chooses which clients can connect. Only authorize an instance you operate or trust.

## What the app accesses and why

After you authorize WHOOP access, the importer reads your available history of physiological cycles, recovery, sleep and workouts. It saves the complete records returned by these endpoints, including your WHOOP user ID, record IDs, timestamps, scores, heart rate measurements, sleep stages and exercise details. It uses this information to calculate personal summaries and track import coverage.

The app requests offline access so it can refresh its credentials when you run a sync. It does not modify your WHOOP records.

## Optional training journal

When the operator enables the journal, authorized MCP clients can create, read and edit local sessions, titles, notes, exercise sets and links to imported workouts. Anyone with access to that instance's tools can use the enabled journal. This information stays separate from the imported WHOOP records and is not sent to WHOOP. Journal responses may include both your entries and measurements from a linked workout.

Optional body logs store timestamps, source and numeric measurements. The FeelFit import helper reads a local CSV or standard input. It excludes device identifiers and sends selected measurements to the local journal server. Keep exports private and check for other household members before importing. Training plans retain schedule revisions and exercise targets. These records have the same access and retention rules as the journal.

## Storage and sharing

The importer saves health records on the host in `data/whoop.db` and OAuth tokens in `secrets/token.json`. The optional journal is stored in `journal/training.db` with the account identifier and associated SQLite files. The app does not encrypt these files itself. Restrict access to the host and backups and use encrypted storage.

The software does not send records to the project maintainers or advertising services. It contacts WHOOP to authorize access and retrieve data. Connected MCP clients can request date ranges, record counts, sync times and health summaries, including for a single day. If you connect a hosted AI service, that provider may receive and retain these results under its own policies. Review your client and hosting settings before connecting.

## Retention and deletion

Local records and credentials remain until removed. Deleting a record in WHOOP does not automatically remove the local copy. To disconnect, stop scheduled imports and revoke the app’s access in WHOOP. To erase local data, stop the server and importer, remove the instance’s databases (including the journal) and associated SQLite files, token file and any copies or backups. Revoking access alone does not erase stored records. Manage any saved conversations or exports separately with the relevant provider.

## Contact

For access or deletion requests, contact the operator of the instance you authorized. For general software questions, contact [the project maintainer](https://github.com/jhubisz) via the [public issue tracker](https://github.com/jhubisz/whoop-mcp-rs/issues). Never post health information, authorization URLs or credentials in a public issue.
