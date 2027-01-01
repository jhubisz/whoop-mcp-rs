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
        assert client.call("get_sleep_impact")["groups"]=={}
        assert client.call("get_training_impact")["excluded_missing_recovery"]==1
        assert client.call("get_training_readiness",date=day)["metrics"]["hrv_ms"]["value"] is None
        assert len(client.call("get_fatigue_trends",date=day)["windows"])==3
        assert client.call("get_recovery_drivers")["factors"][0]["pearson_r"] is None
        print("All 16 base tools OK")
    finally:
        child.terminate()
        child.wait()
    assert not (data.parent/"journal").exists()
    (data.parent/"journal").mkdir()
    with sqlite3.connect(data/"whoop.db") as db:
        db.executescript("create table owner(id,account);insert into owner values(1,'synthetic');")
        for i in range(1,6):
            def insert(kind, **fields):
                db.execute("INSERT INTO records VALUES(?,?,?,?)",
                           (kind,str(i),"2026-02-%02d"%i,json.dumps(fields)))
            insert("workout",start=f"2026-02-0{i}T12:00:00Z",score_state="SCORED",score=dict(strain=i))
            insert("sleep",id=str(i),nap=False,end=f"2026-02-0{i+1}T07:00:00Z",score_state="SCORED",
                   score=dict(stage_summary=dict(total_light_sleep_time_milli=5*3600000,
                              total_rem_sleep_time_milli=3600000,total_slow_wave_sleep_time_milli=3600000)))
            insert("recovery",sleep_id=str(i),created_at="2026-03-01T10:00:00Z",
                   score_state="SCORED",score=dict(recovery_score=90-i))
    original=(data/"whoop.db").read_bytes()
    def reject(name, /, **args):
        try:
            client.call(name, **args)
        except RuntimeError:
            return
        raise AssertionError("Unexpected success: " + name)
    for run in range(2):
        child=subprocess.Popen([exe,"http"],cwd=tmp,env=dict(os.environ,MCP_BIND=bind,MCP_AUTH_TOKEN=token,TEAMSTIC_JOURNAL="1"))
        try:
            for _ in range(80):
                try:
                    client.check(journal=True)
                    break
                except ConnectionRefusedError:
                    time.sleep(.05)
            else:
                raise TimeoutError()
            schemas={t["name"]:t["inputSchema"] for t in client.send("tools/list")["tools"]}
            assert {"exercise","start","end","timezone"} <= schemas["get_exercise_history"]["properties"].keys()
            if run:
                assert client.call("get_body_measurements")["total"] == 3
                assert client.call("get_training_plan",plan_id="abc")["revision"] == 2
                assert client.call("list_journal", **span)["total"]==1
                break
            annotations={t["name"]:t["annotations"] for t in client.send("tools/list")["tools"]}
            assert not annotations["start_workout"]["readOnlyHint"]
            assert annotations["list_journal"]["readOnlyHint"]
            args=dict(session_id="test",title="demo",started_at=record["start"])
            reject("start_workout", **args, whoop_workout_id="missing")
            result=client.call("start_workout", **args)
            reject("start_workout", **args)
            def change(tool,rev,**params):
                return client.call(tool,session_id="test",revision=rev,**params)
            change("log_set",1,sets=[dict(exercise="curl",reps=9)])
            reject("log_set", session_id="test",revision=1,sets=[dict(exercise="curl",reps=9)])
            reject("log_set", session_id="test",revision=2,sets=[dict(exercise="curl",reps=8),dict(exercise="bad",reps=0)])
            change("update_set",2,set_number=1,replacement=dict(exercise="curl",reps=8,weight_kg=10))
            change("update_workout",3,title="new")
            change("finish_workout",4,ended_at=record["end"])
            change("link_workout",5,whoop_workout_id="unique")
            item=client.call("get_journal_entry",session_id="test")
            assert item["entry"]["revision"]==6 and item["summary"]["logged_external_volume_kg"]==80
            assert item["whoop"]["workout_strain"]==9.5
            reject("start_workout",session_id="duplicate",title="retry",whoop_workout_id="unique")
            assert client.call("estimate_1rm",weight_kg=30,reps=10)["estimated_1rm_kg"]==40
            reject("estimate_1rm",weight_kg=20,reps=13)
            reject("get_exercise_history",start=day)
            history=client.call("get_exercise_history",exercise="  CURL ",**span)
            assert history["items"][0]["sets"][0]["estimated_1rm_kg"]==12.67,history
            pr=client.call("get_personal_records")["items"][0]["records"]
            assert pr["session_volume_kg"]["value"]==80
            week=client.call("get_weekly_volume",**span)["items"][0]
            assert week["week_start"]=="2026-12-28" and week["groups"]["biceps"]["reps"]==8
            for i in range(1,6):
                client.call("start_workout",session_id=f"day-{i}",title="demo",
                            started_at=f"2026-02-0{i}T11:00:00Z",ended_at=f"2026-02-0{i}T12:00:00Z",
                            sets=[dict(exercise="curl",reps=5,weight_kg=i,per_hand=True),
                                  dict(exercise="test",duration_sec=60,warmup=True)])
            report=client.call("get_recovery_correlation",start="2026-02-01",end="2026-02-05")
            assert report["peak_workout_strain"]["pearson_r"]==-1,report
            assert report["external_volume_kg"]["pearson_r"]==-1,report
            assert report["work_sets"]["reason"]=="no_variation"
            assert client.call("get_exercise_history",limit=1)["next_offset"]==1
            assert client.call("get_personal_records")["total"]==2
            assert client.call("get_personal_records",include_warmups=True)["total"]==3
            assert client.call("get_sleep_impact")["groups"]["7_to_under_8h"]["pairs"]==5
            assert client.call("get_training_impact")["groups"]["under_7"]["mean_recovery_pct"]==87
            assert client.call("get_recovery_drivers")["factors"][0]["pearson_r"]==-1
            assert client.call("get_training_readiness",date="2026-02-06")["metrics"]["recovery_pct"]["value"]==85
            reject("get_training_impact",start=day)
            for i in [1,2]:
                client.call("start_workout",session_id=f"lift-{i}",title="demo",
                            started_at=f"2026-03-0{i}T11:00:00Z",ended_at=f"2026-03-0{i}T12:00:00Z",
                            sets=[dict(exercise="press",weight_kg=40,reps=9,rir=2)])
                report=client.call("get_exercise_progression",exercise="Press",target_reps=8,increment_kg=2)
                assert report["variants"][0]["suggested_kg"]==(None if i==1 else 42)
            assert client.call("get_exercise_progression",exercise="Press",target_reps=9,increment_kg=2)["variants"][0]["action"]=="hold"
            def advice():
                return client.call("get_exercise_progression",exercise="Press",target_reps=8,increment_kg=10)["variants"][0]["reason"]
            assert advice()=="step_outside_range"
            client.call("update_set",session_id="lift-2",revision=1,set_number=1,replacement=dict(exercise="Press",reps=9))
            assert advice()=="no_positive_external_load"
            client.call("log_set",session_id="lift-2",revision=2,sets=[dict(exercise="Press",reps=8)])
            assert advice()=="set_count_changed"
            m = dict(measured_at="2020-01-01T22:30:00Z", metrics=dict(weight_kg=72.5))
            def log(*rows):
                return client.call("log_body_measurements", measurements=list(rows))
            assert log(m)["inserted"] == 1
            assert log(dict(m, measured_at="2020-01-01T23:30:00+01:00"))["duplicates"] == 1
            other = dict(measured_at="2020-01-01T23:01:00Z", metrics=dict(waist_cm=80, weight_kg=73))
            reject("log_body_measurements", measurements=[other, dict(m, metrics=dict(weight_kg=75))])
            reject("log_body_measurements", measurements=[dict(other, metrics=dict(body_fat_pct=101))])
            assert client.call("get_body_measurements")["total"] == 1
            assert log(other, dict(other, measured_at="2020-01-02T09:00:00Z", metrics=dict(weight_kg=74)))["inserted"] == 2
            assert client.call("get_body_measurements", morning_only=True)["total"] == 2
            trend = client.call("get_body_trends", interval="weekly")
            assert trend["overall"]["metrics"]["weight_kg"]["mean"] == 72.75
            a, b = "2020-01-01", "2020-01-02"
            diff = client.call("compare_body_periods", start_a=a,end_a=a,start_b=b,end_b=b)
            assert diff["mean_delta_b_minus_a"] == {"weight_kg":0.5}
            slot = dict(weekday=3, title="Strength", exercises=[dict(exercise="curl",sets=1,reps=8,weight_kg=5)])
            plan = dict(plan_id="abc", name="demo", start=a, schedule=[slot])
            assert client.call("create_training_plan", **plan)["revision"] == 1
            reject("create_training_plan", **plan)
            reject("update_training_plan", plan=plan, revision=2)
            v2 = dict(plan,start="2020-01-08",schedule=[dict(slot, exercises=[dict(exercise="curl",sets=2)])])
            assert client.call("update_training_plan",plan=v2,revision=1)["revision"] == 2
            assert client.call("get_training_plan",plan_id="abc",revision=1)["plan"]["start"] == a
            assert client.call("get_training_plan")["plans"][0]["revision"] == 2
            for i in [1,8]:
                client.call("start_workout",session_id=f"plan-{i}",title="strength",started_at=f"2020-01-0{i}T09:00:00Z",
                            ended_at=f"2020-01-0{i}T09:30:00Z",sets=[dict(exercise="curl",reps=9,weight_kg=5),
                            dict(exercise="curl",reps=8,weight_kg=5,warmup=True)])
            report = client.call("get_plan_adherence",plan_id="abc",start=a,end="2020-01-15")
            assert [r["status"] for r in report["sessions"]] == ["completed","partial","missed"],report
            assert report["adherence_pct"] == 33.33
            assert client.call("get_training_efficiency",session_id="test")["strain"] == 9.5
            result = client.call("compare_workouts",session_id_a="plan-1",session_id_b="test")
            assert result["a"]["kg_per_min"] == 1.5 and result["delta_b_minus_a"]["logged_external_volume_kg"] == 35
            print("All 24 journal tools OK")

        finally:
            child.terminate()
            child.wait()
    assert original==(data/"whoop.db").read_bytes()
    print("Journal restart OK, WHOOP database unchanged")
