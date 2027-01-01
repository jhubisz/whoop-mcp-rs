"""Run after cargo build. No credentials or external network needed."""
import json, os, pathlib, secrets, sqlite3, subprocess, tempfile, time, urllib.request, urllib.error, socket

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
            assert {t["name"] for t in result["tools"]}=={"coverage","period_summary"},result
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
        def modern(method, params, rid):
            version = "2026-07-28"
            headers = {"Authorization": "Bearer " + token, "Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
            headers.update({"MCP-Protocol-Version": version, "Mcp-Method": method})
            if method == "tools/call":
                headers["Mcp-Name"] = params["name"]
            params["_meta"] = {
                "io.modelcontextprotocol/protocolVersion": version,
                "io.modelcontextprotocol/clientInfo": {"name": "smoke", "version": "1"},
                "io.modelcontextprotocol/clientCapabilities": {},
            }
            post = urllib.request.Request(req.full_url, rpc(rid, method, params).encode(), headers)
            with urllib.request.urlopen(post, timeout=5) as response:
                if response.headers.get_content_type() == "text/event-stream":
                    for line in response:
                        if line.startswith(b"data:") and line[5:].strip():
                            msg = json.loads(line[5:])
                            if msg.get("id") == rid:
                                return msg["result"]
                    raise AssertionError("Missing SSE reply")
                return json.load(response)["result"]

        discovery = modern("server/discover", {}, 4)
        assert "2026-07-28" in discovery["supportedVersions"], discovery
        listing = modern("tools/list", {}, 5)
        assert {t["name"] for t in listing["tools"]} == {"coverage", "period_summary"}
        result = modern("tools/call", {"name": "coverage", "arguments": {}}, 6)
        assert result["content"][0]["text"] == "[]", result
        print("HTTP discovery, tools/list and coverage OK")
    finally:
        child.terminate()
        child.wait()
