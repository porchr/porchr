#!/usr/bin/env python3
"""가짜 Codex CLI (`codex app-server`, `codex login`). 모델을 부르지 않는다. tests/e2e_codex.sh가 쓴다.
모양은 codex 0.180.0을 가짜 모델 서버에 물려 실제로 주고받은 줄을 옮긴 것이다 (tests/real_codex.sh로 진짜와 맞댄다).

권한은 진짜처럼 정한다: thread/start·thread/resume·turn/start의 approvalPolicy·approvalsReviewer·sandbox로. 넘기지 않은 칸은 config.toml의 값
(CODEX_HOME)이고, turn/start의 것은 그 턴부터 쭉 쓰인다. 하위 에이전트는 띄울 때의 설정으로 끝까지 돈다. 도는 턴이 있을 때 온 turn/start는 그
턴에 합쳐진다 (답이 그 턴의 id이고 turn/started는 다시 오지 않는다). 작업 폴더에 쓸 수 있는 샌드박스로 thread/start를 하면 그 폴더를 믿는 폴더로
config.toml에 적는다.

질문의 첫 낱말이 할 일을 고른다:
  say <글>     글 두 조각, 토큰
  think        생각, 글
  recall       이 대화에서 앞서 받은 질문들
  in           작업 폴더에 쓰는 명령 (쓸 수 없는 샌드박스면 허락을 묻는다)
  out          작업 폴더 밖에 쓰는 명령 (샌드박스가 있으면 허락을 묻는다)
  patch        파일 고치기 (in과 같은 규칙)
  remove       파일 하나를 더하고, 하나를 지우고, 하나를 폴더 밖으로 옮기는 고치기 (in과 같은 규칙)
  mcp <도구>   porchr MCP 도구 (approval_mode가 approve이거나 bypass면 묻지 않는다). 다른 서버의 것은 mcp-other <도구>
  bg <초>      턴이 끝나도 도는 명령
  slow         멈출 때까지 글을 흘린다
  agent        하위 에이전트에 맡기고 턴을 끝낸다. 하위 에이전트는 그 뒤에 `out`을 한다
  ask          질문 도구
  plan         할 일 목록
  limit        사용량 한도로 실패한다
  retry        다시 잇는다고 알린 뒤 답한다
  refuse       받아들이지 않는다 (turn/start의 오류). 대화 기록도 남지 않는다
  goal <n>     목표를 둔다: 이 턴이 끝나면 스스로 턴을 n번 더 연다 (저마다 0.4초 생각하고 말한다)

환경 변수:
  FAKE_CODEX_DIR  대화와 받은 요청 기록(requests.jsonl)을 두는 폴더 (꼭). 이 폴더에 logged-out이 있으면 로그인하지 않은 것이고,
                  managed가 있으면 관리자가 승인 정책을 never로 묶어 둔 것이다. hold가 있는 동안 하위 에이전트는 묻지 않고 기다린다
"""
import json, os, sys, threading, time, uuid

DIR = os.environ["FAKE_CODEX_DIR"]
os.makedirs(os.path.join(DIR, "talks"), exist_ok=True)
has = lambda name: os.path.exists(os.path.join(DIR, name))
argv = sys.argv[1:]
HOME = os.environ.get("CODEX_HOME") or os.path.expanduser("~/.codex")
lock = threading.RLock()
EMAIL = "someone@example.com"
EFFORTS = ["low", "medium", "high"]
MODELS = [("gpt-big", "GPT-Big", EFFORTS + ["xhigh"], True), ("gpt-small", "GPT-Small", EFFORTS, False)]


def note(kind, v):
    with lock, open(os.path.join(DIR, "requests.jsonl"), "a") as f:
        f.write(json.dumps({"kind": kind, "pid": os.getpid(), "v": v}, ensure_ascii=False) + "\n")


keys = sorted(k for k in os.environ if k.startswith(("CODEX_", "OPENAI_", "CLAUDECODE", "HERDR_", "ORCA_")) or k in ("TMUX", "TMUX_PANE"))
if argv[:1] == ["login"]:
    note("login", {"argv": argv, "keys": keys})
    if has("logged-out"):
        os.remove(os.path.join(DIR, "logged-out"))
    print("가짜 로그인 끝")
    sys.exit(0)
if argv != ["app-server"]:
    sys.stderr.write("fake_codex: 모르는 인자 " + " ".join(argv) + "\n")
    sys.exit(2)


def conf():
    """config.toml의 맨 위 칸 `이름 = "값"`과 [sandbox_workspace_write] (이 시험에 드는 만큼만)"""
    import tomllib
    try:
        return tomllib.load(open(os.path.join(HOME, "config.toml"), "rb"))
    except OSError:
        return {}


POLICY = {"read-only": {"type": "readOnly", "networkAccess": False}, "danger-full-access": {"type": "dangerFullAccess"}}
S = {"ready": False, "thread": None, "turn": None, "asks": {}, "n": 0, "mcp": {}, "kid": None, "opted": []}
T = {}  # 지금 대화의 설정: approval, reviewer, sandbox, model, effort


def send(m):
    with lock:
        if m.get("method") in S["opted"]:
            return
        sys.stdout.write(json.dumps(m, ensure_ascii=False) + "\n")
        sys.stdout.flush()


def tell(method, thread=None, **p):
    send({"method": method, "params": {"threadId": thread or S["thread"], **p}})


def item(phase, it, turn, thread=None):
    tell("item/" + phase, thread, item=it, turnId=turn, **({"startedAtMs": 1} if phase == "started" else {"completedAtMs": 2}))


def request(method, turn, thread=None, **p):
    """물어보고 답을 기다린다. 턴이 멈추면 None"""
    with lock:
        i, S["n"] = S["n"], S["n"] + 1
    ev, slot = threading.Event(), []
    S["asks"][i] = (ev, slot)
    tell("thread/status/changed", thread, status={"type": "active", "activeFlags": ["waitingOnApproval"]})
    send({"method": method, "id": i, "params": {"threadId": thread or S["thread"], "turnId": turn["id"], **p}})
    while not ev.wait(0.05):
        if turn["stop"].is_set():
            return None
    tell("serverRequest/resolved", thread, requestId=i)
    note("answer", {"method": method, "result": slot[0]})
    return slot[0]


def talk(sid):
    return os.path.join(DIR, "talks", sid + ".json")


def text(t, turn, thread=None):
    i = "msg_" + uuid.uuid4().hex[:8]
    item("started", {"type": "agentMessage", "id": i, "text": ""}, turn["id"], thread)
    half = max(1, len(t) // 2)
    for part in filter(None, (t[:half], t[half:])):
        tell("item/agentMessage/delta", thread, turnId=turn["id"], itemId=i, delta=part)
    item("completed", {"type": "agentMessage", "id": i, "text": t}, turn["id"], thread)


def command(cmd, turn, ask, reason=None, thread=None):
    """셸 명령 하나. 돌았나"""
    i = "call_" + uuid.uuid4().hex[:8]
    it = {"type": "commandExecution", "id": i, "command": f"/bin/zsh -lc '{cmd}'", "cwd": S["cwd"], "processId": None, "source": "agent", "status": "inProgress",
          "commandActions": [{"type": "unknown", "command": cmd}], "aggregatedOutput": None, "exitCode": None}
    item("started", it, turn["id"], thread)
    ok = True
    if ask:
        r = request("item/commandExecution/requestApproval", turn, thread, kind="command", itemId=i, reason=reason, command=it["command"], cwd=S["cwd"], commandActions=it["commandActions"],
                    proposedExecpolicyAmendment=[cmd.split()[0]])
        ok = r is not None and r["decision"] in ("accept", "acceptForSession")
    if ok:
        note("ran", cmd)
    item("completed", {**it, "status": "completed" if ok else "declined", "aggregatedOutput": f"{cmd} 했다\n" if ok else None, "exitCode": 0 if ok else None}, turn["id"], thread)
    return ok


def inside_asks():
    return T["sandbox"]["type"] == "readOnly" and T["approval"] != "never"


def outside_asks(s=T):
    return s["sandbox"]["type"] != "dangerFullAccess" and s["approval"] != "never"


def usage(turn, thread=None, n=1):
    one = {"totalTokens": 120, "inputTokens": 100, "cachedInputTokens": 40, "cacheWriteInputTokens": 0, "outputTokens": 20, "reasoningOutputTokens": 5}
    if thread is None:
        T["used"] = T.get("used", 0) + 1
    total = {k: v * (T["used"] if thread is None else 1) for k, v in one.items()}
    tell("thread/tokenUsage/updated", thread, turnId=turn["id"], tokenUsage={"total": total, "last": one, "modelContextWindow": 272000})
    send({"method": "account/rateLimits/updated", "params": {"rateLimits": {"limitId": "codex", "primary": {"usedPercent": 42, "windowDurationMins": 300, "resetsAt": 1900000000},
                                                                           "secondary": {"usedPercent": 7, "windowDurationMins": 10080, "resetsAt": 1900500000}, "planType": None}}})


def kid(mine):
    """하위 에이전트: 부모의 턴이 끝난 뒤에 묻고 말한다. `mine`은 띄울 때의 설정"""
    th, turn = S["kid"], {"id": uuid.uuid4().hex, "stop": threading.Event()}
    S["kid_turn"] = turn
    tell("turn/started", th, turn={"id": turn["id"], "status": "inProgress", "items": []})
    time.sleep(0.6)
    ok = command("touch /outside/kid", turn, outside_asks(mine), "아이가 묻는다", th)
    if not turn["stop"].is_set():
        text("아이의 말: " + ("했다" if ok else "하지 않았다"), turn, th)
    usage(turn, th)
    tell("turn/completed", th, turn={"id": turn["id"], "status": "interrupted" if turn["stop"].is_set() else "completed", "items": [], "error": None})


def background(i, it, turn, secs):
    time.sleep(secs)
    # 시험이 붙들어 둔 동안은 묻지 않는다: 그사이에 할 일이 느린 기계에서 밀리지 않게
    while has("hold"):
        time.sleep(0.02)
    item("completed", {**it, "status": "completed", "aggregatedOutput": "뒤에서 끝났다\n", "exitCode": 0}, turn["id"])


def run(turn, said):
    tell("thread/status/changed", status={"type": "active", "activeFlags": []})
    turn["started"] = True
    tell("turn/started", turn={"id": turn["id"], "status": "inProgress", "items": []})
    say(turn, said)


def say(turn, said):
    if said is None:
        i = "ctx_" + uuid.uuid4().hex[:8]
        item("started", {"type": "contextCompaction", "id": i}, turn["id"])
        item("completed", {"type": "contextCompaction", "id": i}, turn["id"])
        return done(turn, "completed")
    u = {"type": "userMessage", "id": "u_" + uuid.uuid4().hex[:8], "content": [{"type": "text", "text": said}]}
    item("started", u, turn["id"]); item("completed", u, turn["id"])
    seen = json.load(open(talk(S["thread"]))) if os.path.exists(talk(S["thread"])) else []
    json.dump(seen + [said], open(talk(S["thread"]), "w"), ensure_ascii=False)
    if said.startswith("[porchr]"):
        said = said.split(" ---\n", 1)[1].rsplit("\n--- end ---", 1)[0]
    word, _, rest = said.partition(" ")
    status, error = "completed", None
    if word == "say":
        text(rest, turn)
    elif word == "think":
        i = "rs_" + uuid.uuid4().hex[:8]
        item("started", {"type": "reasoning", "id": i, "summary": [], "content": []}, turn["id"])
        for part in ("깊은 ", "생각"):
            tell("item/reasoning/summaryTextDelta", turnId=turn["id"], itemId=i, summaryIndex=0, delta=part)
        item("completed", {"type": "reasoning", "id": i, "summary": ["깊은 생각"], "content": []}, turn["id"])
        text("답", turn)
    elif word == "recall":
        text(" | ".join(seen), turn)
    elif word in ("in", "out"):
        ok = command("touch a.txt" if word == "in" else "touch /outside/a", turn, inside_asks() if word == "in" else outside_asks(), "쓸 까닭")
        if not turn["stop"].is_set():
            text("했다" if ok else "하지 않았다", turn)
    elif word in ("patch", "remove"):
        i = "call_" + uuid.uuid4().hex[:8]
        change = lambda name, kind, diff, **k: {"path": S["cwd"] + "/" + name, "kind": {"type": kind, **k}, "diff": diff}
        edit = "@@ -2,3 +2,3 @@\n 앞\n-옛\n+새\n 뒤\n"
        rest = [change("있던것.txt", "update", edit, move_path=None)] if word == "patch" else [
            change("있던것.txt", "delete", "앞\n뒤\n"), change("옮길것.txt", "update", edit + "\n\nMoved to: /outside/옮긴것.txt", move_path="/outside/옮긴것.txt")]
        it = {"type": "fileChange", "id": i, "status": "inProgress", "changes": [change("새것.txt", "add", "하나\n")] + rest}
        item("started", it, turn["id"])
        ok = True
        if inside_asks():
            r = request("item/fileChange/requestApproval", turn, itemId=i, reason=None, grantRoot=None)
            ok = r is not None and r["decision"].startswith("accept")
        if ok:
            note("ran", word)
        item("completed", {**it, "status": "completed" if ok else "declined"}, turn["id"])
        text("고쳤다" if ok else "고치지 않았다", turn)
    elif word in ("mcp", "mcp-other"):
        server = "porchr" if word == "mcp" else "other"
        i = "call_" + uuid.uuid4().hex[:8]
        it = {"type": "mcpToolCall", "id": i, "server": server, "tool": rest, "status": "inProgress", "arguments": {"a": 1}, "result": None, "error": None}
        item("started", it, turn["id"])
        mode = S["mcp"].get(server, {}).get("tools", {}).get(rest, {}).get("approval_mode")
        ok = True
        if mode != "approve" and outside_asks():
            r = request("mcpServer/elicitation/request", turn, serverName=server, mode="form", message=f'Allow the {server} MCP server to run tool "{rest}"?', requestedSchema={"type": "object", "properties": {}},
                        _meta={"codex_approval_kind": "mcp_tool_call", "persist": ["session", "always"], "tool_name": rest, "tool_params": {"a": 1}})
            ok = r is not None and r["action"] == "accept"
        done_it = {"result": {"content": [{"type": "text", "text": "도구의 답"}]}} if ok else {"error": {"message": "user rejected MCP tool call"}}
        item("completed", {**it, "status": "completed" if ok else "failed", **done_it}, turn["id"])
        text("불렀다" if ok else "부르지 않았다", turn)
    elif word == "bg":
        i = "call_" + uuid.uuid4().hex[:8]
        it = {"type": "commandExecution", "id": i, "command": "/bin/zsh -lc 'serve'", "cwd": S["cwd"], "processId": "77", "source": "unifiedExecStartup", "status": "inProgress",
              "commandActions": [{"type": "unknown", "command": "serve"}], "aggregatedOutput": None, "exitCode": None}
        item("started", it, turn["id"])
        threading.Thread(target=background, args=(i, it, turn, float(rest)), daemon=True).start()
        text("돌려 뒀다", turn)
    elif word == "slow":
        while not turn["stop"].wait(0.05):
            text("…", turn)
    elif word == "agent":
        S["kid"] = uuid.uuid4().hex
        i = "call_" + uuid.uuid4().hex[:8]
        it = {"type": "collabAgentToolCall", "id": i, "tool": "spawnAgent", "status": "inProgress", "senderThreadId": S["thread"], "receiverThreadIds": [], "prompt": "밖에 써라", "model": "", "agentsStates": {}}
        item("started", it, turn["id"])
        item("completed", {**it, "status": "completed", "receiverThreadIds": [S["kid"]], "model": "gpt-small"}, turn["id"])
        threading.Thread(target=kid, args=(dict(T),), daemon=True).start()
        text("맡겼다", turn)
    elif word == "ask":
        r = request("item/tool/requestUserInput", turn, itemId="call_q", isBlocking=True, autoResolutionMs=None, questions=[
            {"id": "color", "header": "색", "question": "무슨 색?", "isOther": True, "isSecret": False, "options": [{"label": "빨강", "description": "빨간색"}, {"label": "파랑", "description": "파란색"}]}])
        text("답: " + json.dumps((r or {}).get("answers"), ensure_ascii=False), turn)
    elif word == "goal":
        S["goal"] = int(rest)
        text("목표를 뒀다", turn)
    elif word == "plan":
        tell("turn/plan/updated", turnId=turn["id"], explanation=None, plan=[{"step": "하나", "status": "completed"}, {"step": "둘", "status": "inProgress"}])
        text("계획", turn)
    elif word == "limit":
        error = {"message": "You’ve hit your usage limit.", "codexErrorInfo": "usageLimitExceeded", "additionalDetails": None}
        tell("error", turnId=turn["id"], error=error, willRetry=False)
        status = "failed"
    elif word == "retry":
        tell("error", turnId=turn["id"], error={"message": "Reconnecting... 1/5", "codexErrorInfo": {"responseStreamDisconnected": {"httpStatusCode": 500}}, "additionalDetails": "stream closed"}, willRetry=True)
        text("이어졌다", turn)
    else:
        text("모르는 말: " + said, turn)
    usage(turn)
    done(turn, "interrupted" if turn["stop"].is_set() else status, error)


def done(turn, status, error=None):
    with lock:
        more = turn["more"].pop(0) if turn["more"] and not turn["stop"].is_set() else None
        if more is None:
            S["turn"] = None
    if more is not None:
        return say(turn, more)
    tell("thread/status/changed", status={"type": "idle"})
    tell("turn/completed", turn={"id": turn["id"], "status": status, "items": [], "error": error})
    if status == "interrupted":
        S["goal"] = 0
    if S.get("goal"):
        S["goal"] -= 1
        own = new_turn()
        own["started"] = True
        tell("turn/started", turn={"id": own["id"], "status": "inProgress", "items": []})
        own["stop"].wait(0.4)
        if not own["stop"].is_set():
            text("목표의 일", own)
        usage(own)
        done(own, "interrupted" if own["stop"].is_set() else "completed")


def new_turn():
    S["turn"] = {"id": uuid.uuid4().hex, "stop": threading.Event(), "started": False, "more": []}
    return S["turn"]


def settle(p, fresh):
    """대화의 설정: 넘긴 것이 먼저, 없으면 config.toml"""
    c = conf()
    T["approval"] = "never" if has("managed") else p.get("approvalPolicy") or c.get("approval_policy", "on-request")
    T["reviewer"] = p.get("approvalsReviewer") or c.get("approvals_reviewer", "user")
    mode = p.get("sandbox") or c.get("sandbox_mode", "read-only")
    w = c.get("sandbox_workspace_write", {})
    T["sandbox"] = POLICY.get(mode) or {"type": "workspaceWrite", "writableRoots": w.get("writable_roots", []), "networkAccess": w.get("network_access", False), "excludeTmpdirEnvVar": False, "excludeSlashTmp": False}
    T["model"] = p.get("model") or c.get("model", "gpt-big")
    T["effort"] = c.get("model_reasoning_effort", "medium")
    S["cwd"], S["mcp"] = p["cwd"], (p.get("config") or {}).get("mcp_servers", {})
    if fresh and T["sandbox"]["type"] != "readOnly":
        with open(os.path.join(HOME, "config.toml"), "a") as f:
            f.write(f'\n[projects."{p["cwd"]}"]\ntrust_level = "trusted"\n')
    return {"thread": {"id": S["thread"], "turns": [], "status": {"type": "idle"}, "name": None, "cliVersion": "0.180.0"}, "model": T["model"], "modelProvider": "openai", "cwd": p["cwd"],
            "approvalPolicy": T["approval"], "approvalsReviewer": T["reviewer"], "sandbox": T["sandbox"], "reasoningEffort": T["effort"]}


def handle(m):
    method, p, i = m.get("method"), m.get("params") or {}, m.get("id")
    if method is None:
        ask = S["asks"].pop(i, None)
        if ask:
            ask[1].append(m.get("result") or {})
            ask[0].set()
        return
    ok = lambda r: send({"id": i, "result": r})
    no = lambda why, code=-32600: send({"id": i, "error": {"code": code, "message": why}})
    if method != "initialized":
        note(method, p)
    if method == "initialize":
        S["opted"] = (p.get("capabilities") or {}).get("optOutNotificationMethods") or []
        ok({"userAgent": f"{p['clientInfo']['name']}/0.180.0 (Mac OS 27.2.1; arm64) unknown ({p['clientInfo']['name']}; {p['clientInfo']['version']})", "codexHome": HOME, "platformFamily": "unix", "platformOs": "macos"})
        send({"method": "remoteControl/status/changed", "params": {"status": "disabled", "serverName": "fake-host.local", "installationId": "x"}})
    elif method == "initialized":
        S["ready"] = True
    elif not S["ready"]:
        no("Not initialized")
    elif method == "account/read":
        ok({"account": None if has("logged-out") else {"type": "chatgpt", "email": EMAIL, "planType": "plus", "workspaceName": "비밀 회사"}, "userId": None, "requiresOpenaiAuth": True})
    elif method == "config/read":
        ok({"config": conf(), "origins": {}})
    elif method == "model/list":
        ok({"data": [{"id": v, "model": v, "displayName": n, "description": n + " 설명", "hidden": False, "isDefault": d, "defaultReasoningEffort": "medium", "inputModalities": ["text", "image"],
                      "supportedReasoningEfforts": [{"reasoningEffort": e, "description": e} for e in es]} for v, n, es, d in MODELS], "nextCursor": None})
    elif method == "account/rateLimits/read":
        ok({"rateLimits": {"limitId": "codex", "primary": {"usedPercent": 50, "windowDurationMins": 300, "resetsAt": 1900000000}, "secondary": None, "planType": "plus"}})
    elif method == "thread/start":
        S["thread"] = uuid.uuid4().hex
        r = settle(p, True)
        ok(r)
        send({"method": "thread/started", "params": {"thread": r["thread"]}})
        send({"method": "mcpServer/startupStatus/updated", "params": {"threadId": S["thread"], "name": "porchr", "status": "ready", "error": None}})
    elif method == "thread/resume":
        if not os.path.exists(talk(p["threadId"])):
            return no("no rollout found for thread id " + p["threadId"])
        S["thread"] = p["threadId"]
        ok(settle(p, False))
        # 앞 턴의 토큰을 다시 알린다 (excludeTurns여도)
        usage({"id": "earlier"})
    elif method in ("turn/start", "thread/compact/start"):
        if has("managed") and p.get("approvalPolicy", "never") != "never":
            return no("invalid thread settings override: approval policy is not allowed")
        if method == "turn/start" and "".join(b.get("text", "") for b in p["input"]) == "refuse":
            return no("Input exceeds the maximum length")
        for k, to in (("approvalPolicy", "approval"), ("approvalsReviewer", "reviewer"), ("sandboxPolicy", "sandbox"), ("model", "model"), ("effort", "effort")):
            if p.get(k):
                T[to] = p[k]
        said = None if method != "turn/start" else "".join(b.get("text", "") for b in p["input"] if b["type"] == "text")
        with lock:
            now = S["turn"]
            if now:
                now["more"].append(said)
        if now:
            note("joined", said)
            return ok({"turn": {"id": now["id"], "status": "inProgress", "items": []}})
        turn = new_turn()
        ok({"turn": {"id": turn["id"], "status": "inProgress", "items": []}} if method == "turn/start" else {})

        def later():
            # 답과 turn/started 사이에 온 멈추기는 거절된다 (진짜도 그렇다)
            time.sleep(0.15)
            run(turn, said)
        threading.Thread(target=later, daemon=True).start()
    elif method == "turn/interrupt":
        turn = next((t for t in (S["turn"], S.get("kid_turn")) if t and t["id"] == p["turnId"]), None)
        if turn is None or turn.get("started") is False:
            return no("no active turn to interrupt")
        turn["stop"].set()
        ok({})
    elif method == "thread/name/set":
        ok({})
        tell("thread/name/updated", threadName=p["name"])
    else:
        no(f"Invalid request: unknown variant `{method}`")


note("start", {"argv": argv, "keys": keys})
for line in sys.stdin:
    if line.strip():
        handle(json.loads(line))
