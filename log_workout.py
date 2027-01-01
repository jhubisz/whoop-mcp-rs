"""Log an explicitly selected WHOOP workout through the local MCP endpoint."""
import argparse
import json
import sys
from pathlib import Path
from check_mcp import LocalClient


def record(client, date, workout_id, title, groups):
    activity = client.call("get_workout_details", workout_id=workout_id)["workout"]
    if activity["local_date"] != date or activity["workout_id"] != workout_id:
        raise ValueError("Check date (Europe/Warsaw) and workout ID")
    sets = []
    for group in groups:
        item = dict(group)
        repeat = item.pop("repeat", 1)
        if type(repeat) is not int or not 1 <= repeat <= 150 or len(sets) + repeat > 150:
            raise ValueError("Expected 1–150 sets")
        sets.extend([item] * repeat)
    key = "whoop-" + workout_id
    try:
        client.call("start_workout", session_id=key, title=title,
                    whoop_workout_id=workout_id, sets=sets)
    except RuntimeError as err:
        if "already logged" not in str(err):
            raise
        print("Already logged. Checking the existing entry without overwriting it.")
    result = client.call("get_journal_entry", session_id=key)
    entry = result["entry"]
    saved = [{k: v for k, v in item.items() if v is not None} for item in entry["sets"]]
    if entry["whoop_workout_id"] != workout_id or entry["title"] != title or saved != sets:
        raise RuntimeError("Stored entry differs. Review with get_journal_entry before editing.")
    print(json.dumps(result["summary"], ensure_ascii=False, indent=2))
    print("Verified local entry and WHOOP link.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--date", required=True)
    parser.add_argument("--id", required=True)
    parser.add_argument("--title", required=True)
    parser.add_argument("--token-file", type=Path, default=Path("/srv/teamstic/config/mcp_auth_token"))
    args = parser.parse_args()
    client = LocalClient(args.token_file.read_text().strip())
    client.check(journal=True)
    record(client, args.date, args.id, args.title, json.load(sys.stdin))
