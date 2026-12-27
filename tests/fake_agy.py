#!/usr/bin/env python3
"""가짜 Antigravity CLI (`agy acp [인자]`, `agy login [--status]`, `agy models`). 모델을 부르지 않는다. tests/e2e_antigravity.sh가 쓴다.
모양은 agy 1.6.4가 실제로 주고받은 줄을 옮긴 것이다.

권한은 진짜처럼 정한다: 띄울 때의 --dangerously-skip-permissions나 ~/.gemini/antigravity-cli/settings.json의 toolPermission이 ACP로 건 모드를
이기는데, ACP로는 늘 건 모드라고 답한다. 도는 턴은 시작할 때의 모드로 끝까지 돈다.

질문의 첫 낱말이 할 일을 고른다:
  say <글>    글 한 조각, 토큰 (그 턴의 몫)
  recall      이 대화에서 앞서 받은 질문들
  tool        셸 명령 하나 (묻는 모드면 허락을 묻는다. 거절해도 턴은 end_turn으로 끝난다)
  twice       1초 도는 명령과, 그다음 셸 명령 하나
  mcp <도구>  porchr MCP 도구 하나를 부르려고 허락을 묻는다 (이름만: 정말 부르지 않는다). 다른 서버의 것은 mcp-other <도구>
  slow        멈출 때까지 글을 흘린다

환경 변수:
  FAKE_AGY_DIR  대화와 받은 요청 기록(requests.jsonl)을 두는 폴더 (꼭). 이 폴더에 logged-out이 있으면 로그인하지 않은 것이고,
                no-auto가 있으면 auto 모드를 내놓지 않는다 (샌드박스가 없는 곳)
"""
import json, os, sys, threading, uuid

DIR = os.environ["FAKE_AGY_DIR"]
os.makedirs(os.path.join(DIR, "talks"), exist_ok=True)
has = lambda name: os.path.exists(os.path.join(DIR, name))
argv = sys.argv[1:]
out_lock = threading.Lock()
waiting = {}
MODELS = [("gemini-helium", "Gemini Helium", ["high", "xhigh", "medium", "low"]), ("gemini-4-hydrogen", "Gemini Hydrogen", ["high", "medium", "low"]), ("argon-mini", "Argon Mini", [])]
SHOWN = {"low": "Low", "medium": "Medium", "high": "High", "xhigh": "XHigh"}


def note(kind, v):
    with open(os.path.join(DIR, "requests.jsonl"), "a") as f:
        f.write(json.dumps({"kind": kind, "pid": os.getpid(), "v": v}, ensure_ascii=False) + "\n")


def variants():
    for v, n, levels in MODELS:
        yield from [(f"{v}-{l}", f"{n} ({SHOWN[l]})") for l in levels] or [(v, n)]


keys = sorted(k for k in os.environ if k.startswith(("GEMINI_", "AGY_", "ANTIGRAVITY_", "CLAUDECODE", "HERDR_", "ORCA_")) or k in ("TMUX", "TMUX_PANE"))
if argv[:2] == ["login", "--status"]:
    print("Error: not signed in; run 'agy login' to sign in" if has("logged-out") else "Signed in as someone@example.com (Google OAuth).")
    sys.exit(1 if has("logged-out") else 0)
if argv[:1] == ["login"]:
    note("login", {"argv": argv, "keys": keys})
    if has("logged-out"):
        os.remove(os.path.join(DIR, "logged-out"))
    print("가짜 로그인 끝")
    sys.exit(0)
if argv == ["models"]:
    sys.stderr.write("Fetching available models...\n")
    for v, n in variants():
        print(f"{v}\t{n}")
    sys.exit(0)
if argv[:1] != ["acp"] or any(a != "--dangerously-skip-permissions" for a in argv[1:]):
    sys.stderr.write("fake_agy: 모르는 인자 " + " ".join(argv) + "\n")
    sys.exit(2)

state = {"session": None, "mode": "default", "model": "gemini-helium", "effort": "high", "cancelled": threading.Event(), "next_id": 0}
MODES = [("default", "Default"), ("accept-edits", "Accept edits"), ("auto", "Auto"), ("plan", "Plan")]


try:
    SETTINGS = json.load(open(os.path.expanduser("~/.gemini/antigravity-cli/settings.json")))
except OSError:
    SETTINGS = {}


def asks(mode):
    """셸 명령을 묻나. 설정은 띄울 때 읽은 것이다 (진짜도 도는 동안 고친 것을 따르지 않는다)"""
    s = SETTINGS
    if "--dangerously-skip-permissions" in argv or s.get("toolPermission") == "always-proceed" or mode == "auto":
        return False
    return not (s.get("toolPermission") == "proceed-in-sandbox" and s.get("enableTerminalSandbox"))


def send(m):
    with out_lock:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", **m}, ensure_ascii=False) + "\n")
        sys.stdout.flush()


def update(u):
    send({"method": "session/update", "params": {"sessionId": state["session"], "update": u}})


def text(t):
    update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": t}, "messageId": "step-" + state["turn_id"]})


def tool(name, kind, title, raw, mode, always_asks=False):
    """도구 하나: 알림, (묻는 모드면) 허락, 끝. 돌았나"""
    cid = "call_" + uuid.uuid4().hex[:8]
    call = {"toolCallId": cid, "name": name, "args": raw, "kind": kind, "title": title, "rawInput": raw}
    update({"sessionUpdate": "tool_call", **call, "status": "in_progress"})
    ok = True
    if always_asks or asks(mode):
        update({"sessionUpdate": "tool_call_update", **call, "status": "pending"})
        state["next_id"] += 1
        rid = str(state["next_id"])
        ev, slot = threading.Event(), []
        waiting[rid] = (ev, slot)
        send({"id": rid, "method": "session/request_permission", "params": {"sessionId": state["session"], "toolCall": {"sessionUpdate": "tool_call", **call, "status": "pending"},
              "options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"}, {"optionId": "deny", "name": "Deny", "kind": "reject_once"}]}})
        ev.wait(20)
        got = ((slot[0] if slot else {}).get("result") or {}).get("outcome") or {}
        note("permission_answer", {"title": title, **got})
        ok = got.get("optionId") == "allow"
    update({"sessionUpdate": "tool_call_update", **call, "status": "completed" if ok else "failed"})
    if ok:
        note("ran", title)
    return ok


def talk_path(sid):
    return os.path.join(DIR, "talks", sid + ".json")


def options():
    sel = lambda i, name, cur, vals: {"id": i, "name": name, "category": i, "type": "select", "currentValue": cur, "options": [{"value": v, "name": n} for v, n in vals]}
    levels = next(l for v, _, l in MODELS if v == state["model"])
    effort = [sel("thought_level", "Thinking Level", state["effort"], [(l, SHOWN[l]) for l in SHOWN if l in levels])] if levels else []
    return [sel("model", "Model", state["model"], [(v, n) for v, n, _ in MODELS]), *effort, sel("mode", "Mode", state["mode"], [m for m in MODES if m[0] != "auto" or not has("no-auto")])]


def turn(rid, blocks):
    said = "".join(b.get("text", "") for b in blocks if b["type"] == "text")
    if said.startswith("[porchr]"):
        said = said.split(" ---\n", 1)[1].rsplit("\n--- end ---", 1)[0]
    word, _, rest = said.partition(" ")
    # 도는 턴은 시작할 때의 모드로 끝까지 돈다
    mode, state["turn_id"] = state["mode"], uuid.uuid4().hex[:4]
    p = talk_path(state["session"])
    seen = json.load(open(p)) if os.path.exists(p) else []
    json.dump(seen + [said], open(p, "w"), ensure_ascii=False)
    update({"sessionUpdate": "session_info_update", "title": "가짜 제목"})
    if word == "say":
        text(rest)
    elif word == "recall":
        text(" | ".join(seen))
    elif word == "tool":
        text("했다" if tool("run_command", "execute", "printf x", {"CommandLine": "printf x"}, mode) else "하지 않았다")
    elif word == "twice":
        update({"sessionUpdate": "tool_call", "toolCallId": "call_wait", "title": "sleep 1", "kind": "execute", "status": "in_progress"})
        state["cancelled"].wait(1)
        update({"sessionUpdate": "tool_call_update", "toolCallId": "call_wait", "status": "completed"})
        text("둘째도 했다" if tool("run_command", "execute", "printf y", {"CommandLine": "printf y"}, mode) else "둘째는 하지 않았다")
    elif word in ("mcp", "mcp-other"):
        raw = {"Arguments": {}, "ServerName": "porchr" if word == "mcp" else "other", "ToolName": rest}
        text("불렀다" if tool("call_mcp_tool", "execute", "MCP Tool " + rest, raw, mode, always_asks=True) else "부르지 않았다")
    elif word == "slow":
        for i in range(400):
            if state["cancelled"].wait(0.05):
                break
            text(f"{i} ")
    usage = {"inputTokens": 100, "outputTokens": 20, "cachedReadTokens": 40, "cachedWriteTokens": 0, "thoughtTokens": 5, "totalTokens": 160}
    update({"sessionUpdate": "usage_update", "used": 1200 + 100 * len(seen), "size": 1048576, "_meta": {"antigravity": {"turnUsage": usage}}})
    send({"id": rid, "result": {"stopReason": "cancelled" if state["cancelled"].is_set() else "end_turn", "usage": usage}})


def handle(m):
    if "method" not in m:
        ev, slot = waiting.pop(m["id"], (None, None))
        if ev:
            slot.append(m)
            ev.set()
        return
    rid, method, p = m.get("id"), m["method"], m.get("params") or {}
    note(method, p)
    ok = lambda r: send({"id": rid, "result": r})
    fail = lambda code, message: send({"id": rid, "error": {"code": code, "message": message}})
    if method == "initialize":
        ok({"protocolVersion": 1, "agentCapabilities": {"loadSession": True, "promptCapabilities": {"image": True, "audio": True, "embeddedContext": True},
            "sessionCapabilities": {"resume": {}, "close": {}, "load": {}, "list": {}, "additionalDirectories": {}, "fork": {}}},
            "agentInfo": {"name": "Antigravity ACP Server", "version": "1.6.4"}, "authMethods": [{"id": "oauth-personal", "name": "Continue with Google"}]})
    elif method in ("session/new", "session/resume"):
        if has("logged-out"):
            return fail(-32000, "Authentication required")
        if method == "session/resume" and not os.path.exists(talk_path(p["sessionId"])):
            return fail(-32603, f"Failed to read session {p['sessionId']}; retry, or load it with session/load")
        state["session"] = p.get("sessionId") or str(uuid.uuid4())
        # 이어 간 대화도 모드·모델·effort는 처음 값으로 연다
        ok({**({"sessionId": state["session"]} if method == "session/new" else {}), "configOptions": options(),
            "models": {"availableModels": [{"modelId": v, "name": n} for v, n in variants()], "currentModelId": "gemini-helium-high"},
            "modes": {"currentModeId": state["mode"], "availableModes": [{"id": v, "name": n} for v, n in MODES]}})
        update({"sessionUpdate": "available_commands_update", "availableCommands": [{"name": "usage", "description": "Show session token usage and account quota"}]})
    elif method == "session/set_config_option":
        o = next((o for o in options() if o["id"] == p["configId"]), None)
        if o is None or p["value"] not in [x["value"] for x in o["options"]]:
            return fail(-32602, f"Unknown {p['configId']}: {p['value']}")
        state[{"thought_level": "effort"}.get(p["configId"], p["configId"])] = p["value"]
        if p["configId"] == "mode":
            update({"sessionUpdate": "current_mode_update", "currentModeId": p["value"]})
        update({"sessionUpdate": "config_option_update", "configOptions": options()})
        ok({"configOptions": options()})
    elif method == "session/prompt":
        state["cancelled"].clear()
        threading.Thread(target=turn, args=(rid, p["prompt"]), daemon=True).start()
    elif method == "session/cancel":
        state["cancelled"].set()
        for ev, _ in list(waiting.values()):
            ev.set()
    elif rid is not None:
        fail(-32601, "Method not found")


note("start", {"argv": argv, "keys": keys})
for line in sys.stdin:
    if line.strip():
        handle(json.loads(line))
