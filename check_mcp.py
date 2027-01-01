"""Probe the local HTTP server. No proxy, redirects or tokens in arguments."""
import argparse
import http.client
import json
from pathlib import Path

TOOLS = {
    "get_recovery_drivers", "get_sleep_impact", "get_training_impact",
    "get_training_readiness", "get_fatigue_trends",
    "coverage", "period_summary", "get_daily_overview", "get_workouts",
    "get_workout_details", "get_sleep_details", "get_recovery_details",
    "get_daily_strain", "get_baseline", "get_trends", "compare_periods",
}


JOURNAL_TOOLS = {
    "log_body_measurements", "get_body_measurements", "get_body_trends", "compare_body_periods",
    "create_training_plan", "get_training_plan", "update_training_plan", "get_plan_adherence",
    "compare_workouts", "get_training_efficiency",
    "get_exercise_progression", "start_workout", "log_set", "update_set", "update_workout", "finish_workout",
    "link_workout", "get_journal_entry", "list_journal",
    "get_exercise_history", "get_personal_records", "estimate_1rm",
    "get_weekly_volume", "get_recovery_correlation",
}


class LocalClient:
    def __init__(self, token, port=8080):
        self.port = port
        self.token = token
        self.rid = 0

    def send(self, method, **params):
        version = "2026-07-28"
        headers = {
            "Authorization": "Bearer " + self.token,
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
            "MCP-Protocol-Version": version,
            "Mcp-Method": method,
        }
        if method == "tools/call":
            headers["Mcp-Name"] = params["name"]
        params["_meta"] = {
            "io.modelcontextprotocol/protocolVersion": version,
            "io.modelcontextprotocol/clientInfo": {"name": "local-check", "version": "0.2.0"},
            "io.modelcontextprotocol/clientCapabilities": {},
        }
        self.rid += 1
        data = json.dumps(dict(jsonrpc="2.0", id=self.rid, method=method, params=params))
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=15)
        try:
            conn.request("POST", "/mcp", data, headers)
            r = conn.getresponse()
            if r.status != 200:
                raise RuntimeError(f"{method} returned HTTP {r.status}")
            if r.headers.get_content_type() == "text/event-stream":
                for line in r:
                    if line.startswith(b"data:") and line[5:].strip():
                        msg = json.loads(line[5:])
                        if msg.get("id") == self.rid:
                            break
                else:
                    raise RuntimeError("Missing SSE reply")
            else:
                msg = json.load(r)
            if "result" not in msg or msg.get("id") != self.rid:
                raise RuntimeError(f"{method} failed")
            return msg["result"]
        finally:
            conn.close()

    def check(self, journal=False):
        discovery = self.send("server/discover")
        if "2026-07-28" not in discovery["supportedVersions"]:
            raise RuntimeError("Missing protocol version")
        names = {t["name"] for t in self.send("tools/list")["tools"]}
        required = TOOLS | JOURNAL_TOOLS if journal else TOOLS
        if required - names:
            raise RuntimeError(f"Missing tools: {sorted(required - names)}")
        print(f"MCP OK: {len(names)} tools")

    def call(self, name, /, **args):
        result = self.send("tools/call", name=name, arguments=args)
        if result.get("isError"):
            raise RuntimeError(result["content"][0]["text"])
        return json.loads(result["content"][0]["text"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--journal", action="store_true", help="Require all local journal tools")
    parser.add_argument("--progress", action="store_true", help="Probe read-only journal and recovery reports")
    parser.add_argument("--date", help="Print workout details for a local YYYY-MM-DD")
    parser.add_argument("--token-file", type=Path,
                        default=Path("/srv/teamstic/config/mcp_auth_token"))
    args = parser.parse_args()
    client = LocalClient(args.token_file.read_text().strip())
    client.check(args.journal or args.progress)
    if args.progress:
        client.call("get_training_plan")
        client.call("get_body_trends", limit=1)
        counts = client.call("get_body_measurements", limit=1)
        print(f"Body log OK: {counts['measurements']} readings, {counts['days']} days")
        for tool in ("get_recovery_drivers", "get_sleep_impact", "get_training_impact",
                     "get_training_readiness", "get_fatigue_trends"):
            client.call(tool)
            print(f"{tool} OK")
        client.call("get_exercise_progression", exercise="probe", target_reps=8)
        print("get_exercise_progression OK")
        for tool in ("get_exercise_history", "get_personal_records", "get_weekly_volume"):
            result = client.call(tool, limit=1)
            print(f"{tool} OK ({result['total']} rows)")
        if client.call("estimate_1rm", weight_kg=30, reps=10)["estimated_1rm_kg"] != 40:
            raise RuntimeError("Unexpected estimate")
        print("estimate_1rm OK")
        result = client.call("get_recovery_correlation")
        print("get_recovery_correlation OK")
        for metric in ("peak_workout_strain", "work_sets", "external_volume_kg"):
            print(f"  {metric}: {result[metric]['pairs']} pairs")
    if args.date:
        result = client.call("get_daily_overview", date=args.date)
        for workout in result["workouts"]:
            workout.pop("workout_id", None)
        print(json.dumps(result["workouts"], indent=2))
