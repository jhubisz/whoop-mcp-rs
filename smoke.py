"""Run after cargo build. No credentials or external network needed."""
import json, os, pathlib, secrets, sqlite3, subprocess, tempfile, time, urllib.request, urllib.error, socket

from check_mcp import LocalClient, TOOLS

exe = pathlib.Path("target/debug/whoop-mcp-rs").resolve()
def rpc(id, method, params):
    return json.dumps(dict(jsonrpc="2.0", id=id, method=method, params=params))

init = rpc(1,"initialize",dict(protocolVersion="2025-03-26",capabilities={},clientInfo={"name":"smoke","version":"1"}))
ready = '{"jsonrpc":"2.0","method":"notifications/initialized"}'
calls = [init, ready, rpc(2,"tools/list",{}),rpc(3,"tools/call",dict(name="coverage",arguments={}))]
with tempfile.TemporaryDirectory() as tmp:
    data = pathlib.Path(tmp)/"data"
    data.mkdir()
    with sqlite3.connect(data/"whoop.db") as db:
        db.executescript("create table records(kind,id,day,body);create table sync_log(kind,synced);")
    child = subprocess.Popen([exe,"stdio"],cwd=tmp,stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True)
    for i,call in enumerate(calls):
        print(call,file=child.stdin,flush=True)
        if i==1:
            continue
        result=json.loads(child.stdout.readline())["result"]
        if i==2:
            assert {t["name"] for t in result["tools"]}==TOOLS,result
        if i==3:
            assert result["content"][0]["text"]=="[]", result
    child.stdin.close()
    assert child.wait(timeout=5)==0
    print("stdio OK")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1",0))
        bind="127.0.0.1:"+str(sock.getsockname()[1])
    token=secrets.token_hex(32)
    child=subprocess.Popen([exe,"http"],cwd=tmp,env=dict(os.environ,MCP_BIND=bind,MCP_AUTH_TOKEN=token))
    try:
        req=urllib.request.Request("http://"+bind+"/mcp",init.encode(),{"Content-Type":"application/json","Accept":"application/json, text/event-stream"})
        for _ in range(50):
            try:
                urllib.request.urlopen(req,timeout=3)
                raise AssertionError("missing bearer accepted")
            except urllib.error.HTTPError as error:
                assert error.code==401
                break
            except urllib.error.URLError:
                time.sleep(.05)
        else:
            raise TimeoutError()
        req.add_header("Authorization","Bearer "+token)
        with urllib.request.urlopen(req,timeout=5) as response:
            assert response.status==200
            assert b"protocolVersion" in response.read()
        print("HTTP OK")
        client = LocalClient(token, int(bind.split(":")[1]))
        client.check()
        assert client.call("coverage") == []
        with sqlite3.connect(data/"whoop.db") as db:
            row = dict(id="unique", sport_name="activity", start="2026-12-31T23:15:00Z",
                       end="2027-01-01T00:15:00Z", score_state="SCORED",
                       score=dict(strain=9.5, max_heart_rate=158))
            db.execute("INSERT INTO records VALUES('workout','unique','2026-12-31',?)",
                       (json.dumps(row),))
        day = "2027-01-01"
        span = dict(start=day, end=day)
        assert client.call("period_summary", **span)["workouts"] == 0
        record = client.call("get_daily_overview", date=day)["workouts"][0]
        assert record["duration_sec"] == 3600 and record["max_bpm"] == 158
        assert client.call("get_workouts", **span)["workouts"] == [record]
        assert client.call("get_workout_details", workout_id="unique")["workout"] == record
        assert client.call("get_daily_strain", date=day)["cycles"] == []
        assert client.call("get_recovery_details", date=day)["recoveries"] == []
        assert client.call("get_sleep_details", date=day)["sleeps"] == []
        assert client.call("get_baseline", date=day)["baseline"]["workouts"] == 0
        assert client.call("get_trends", interval="weekly", **span)["periods"][0]["workouts"] == 1
        comp = client.call("compare_periods", start_a=day, end_a=day, start_b=day, end_b=day)
        assert comp["mean_delta_b_minus_a"]["workout_strain"] == 0
        print("All 11 tool calls OK")
    finally:
        child.terminate()
        child.wait()
