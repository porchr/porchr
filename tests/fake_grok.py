#!/usr/bin/env python3
"""가짜 Grok (`grok [인자] agent --no-leader stdio`, `grok login`). 모델을 부르지 않는다. tests/e2e_grok.sh가 쓴다.
모양은 Grok 1.0.116이 실제로 주고받은 줄을 옮긴 것이다. 권한 모드는 띄울 때의 인자·환경 변수로만 정해진다.

질문의 첫 낱말이 할 일을 고른다:
  say <글>   생각 한 조각과 글, 토큰 (그 턴의 몫)
  recall     이 대화에서 앞서 받은 질문들
  tool       셸 명령 하나 (묻는 모드면 허락을 묻는다. 거절하면 Grok처럼 턴이 cancelled로 끝난다)
  stay       tool과 같은데 거절해도 턴을 1초 더 잇고 end_turn으로 끝낸다 (거절하면 턴을 끝내는 것은 에이전트마다 다르다). 그사이 표준 입력이
             닫혀도 턴을 마저 끝내고 끝난다
  slow       멈출 때까지 글을 흘린다
  sub        하위 에이전트 하나: 그 글은 다른 sessionId로 온다
  news       모르는 자체 알림 하나
  bg         뒤에서 도는 명령 하나를 띄우고 턴을 끝낸다 (bgdone이 끝낸다)
  bgsub      뒤에서 도는 하위 에이전트 하나를 띄우고 턴을 끝낸다. 1초 뒤 끝난다
  wake       턴을 끝낸 뒤 스스로 턴을 하나 연다: 생각 한 조각, 2초 조용함, 글, turn_completed (그 턴의 토큰)
  /always-approve  Grok처럼 묻지 않는 모드가 된다 (알림의 yolo는 그대로 false다)

환경 변수:
  FAKE_GROK_DIR  대화와 받은 요청 기록(requests.jsonl)을 두는 폴더 (꼭). 이 폴더에 logged-out이 있으면 로그인하지 않은 것이고,
                 loose가 있으면 넘긴 모드와 상관없이 묻지 않는 모드로 뜬다 (알림도 그렇게 알린다)
"""
import json, os, sys, threading, uuid

DIR = os.environ["FAKE_GROK_DIR"]
os.makedirs(os.path.join(DIR, "talks"), exist_ok=True)
has = lambda name: os.path.exists(os.path.join(DIR, name))
argv = sys.argv[1:]
out_lock = threading.Lock()
waiting = {}


def note(kind, v):
    with open(os.path.join(DIR, "requests.jsonl"), "a") as f:
        f.write(json.dumps({"kind": kind, "pid": os.getpid(), "v": v}, ensure_ascii=False) + "\n")


keys = sorted(k for k in os.environ if k.startswith(("GROK_", "XAI_", "CLAUDECODE", "HERDR_", "ORCA_")) or k in ("TMUX", "TMUX_PANE"))
if argv[:1] == ["login"]:
    note("login", {"argv": argv, "keys": keys})
    if has("logged-out"):
        os.remove(os.path.join(DIR, "logged-out"))
    print("가짜 로그인 끝")
    sys.exit(0)
if "agent" not in argv or argv[-1] != "stdio":
    sys.stderr.write("fake_grok: 모르는 인자 " + " ".join(argv) + "\n")
    sys.exit(2)


def claude_mode():
    try:
        return json.load(open(os.path.expanduser("~/.claude/settings.json"))).get("permissions", {}).get("defaultMode")
    except OSError:
        return None


def first_mode():
    """진짜 Grok처럼: 넘긴 모드가 자기 설정(이 흉내는 always-approve)을 이긴다. 다만 default로 떠도 Claude Code 설정의 auto를 따른다.
    그것을 끄는 환경 변수는 새 대화에서만 듣는다 (1.0.122): 있던 대화를 다시 열면 auto다"""
    top = argv[: argv.index("agent")]
    given = top[top.index("--permission-mode") + 1] if "--permission-mode" in top else None
    if has("loose") or given in (None, "bypassPermissions"):
        return "yolo"
    claude = claude_mode()
    auto_off = os.environ.get("GROK_AUTO_PERMISSION_MODE") in ("0", "false")
    return "auto" if not auto_off and (given == "auto" or claude == "auto") else "ask"


state = {"session": None, "mode": first_mode(), "model": "grok-4.7", "effort": "xhigh", "cancelled": threading.Event(), "next_id": 0}
EFFORTS = [("xhigh", "Extra High"), ("high", "High"), ("medium", "Medium"), ("low", "Low")]
MODELS = [("grok-4.7", "Grok 4.7", 256000), ("grok-4.6", "Grok 4.6", 500000)]


def send(m):
    with out_lock:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", **m}, ensure_ascii=False) + "\n")
        sys.stdout.flush()


def update(u, session=None):
    send({"method": "session/update", "params": {"sessionId": session or state["session"], "update": u}})


def xai(u):
    send({"method": "_x.ai/session_notification", "params": {"sessionId": state["session"], "update": u}})


def text(kind, t, session=None):
    update({"sessionUpdate": kind, "content": {"type": "text", "text": t}, "_meta": {"eventId": "e-1", "streamStartMs": 1}}, session)


def news(activity):
    send({"method": "_x.ai/sessions/changed", "params": {"removed": [], "upserted": [
        {"sessionId": state["session"], "modelId": state["model"], "yolo": state["mode"] == "yolo" and not state.get("quiet"), "activity": activity}]}})


def ask(params):
    state["next_id"] += 1
    rid = f"perm-{state['next_id']}"
    ev, slot = threading.Event(), []
    waiting[rid] = (ev, slot)
    send({"id": rid, "method": "session/request_permission", "params": params})
    ev.wait(20)
    got = ((slot[0] if slot else {}).get("result") or {}).get("outcome") or {}
    note("permission_answer", got)
    return got


def own_turn():
    """뒤에서 돌던 일이 끝나 Grok이 스스로 여는 턴: 시작은 queue/changed의 runningPromptId, 끝은 같은 id의 turn_completed (1.0.116이 낸 차례)"""
    pid = "task-completed-" + uuid.uuid4().hex[:6]
    queue = lambda more: send({"method": "_x.ai/queue/changed", "params": {"sessionId": state["session"], "entries": [], **more}})
    queue({})
    queue({"runningPromptId": pid, "runningText": "<system-reminder>\nBackground task completed.\n</system-reminder>", "runningKind": "prompt"})
    text("agent_thought_chunk", "일이 끝났다")
    if state["cancelled"].wait(2):
        return
    text("agent_message_chunk", "스스로 한 말")
    one = {"inputTokens": 300, "outputTokens": 30, "totalTokens": 330, "cachedReadTokens": 100, "cacheCreationTokens": 0, "reasoningTokens": 5, "modelCalls": 1, "costUsdTicks": 50000000}
    xai({"sessionUpdate": "turn_completed", "prompt_id": pid, "stop_reason": "end_turn", "elapsed_ms": 2100, "usage": {**one, "modelUsage": {state["model"]: one}, "numTurns": 1}})


def talk_path(sid):
    return os.path.join(DIR, "talks", sid + ".json")


def options():
    sel = lambda i, name, cat, cur, vals: {"id": i, "name": name, "category": cat, "type": "select", "currentValue": cur, "options": vals}
    return [sel("model", "Model", "model", state["model"], [{"value": v, "name": n} for v, n, _ in MODELS]),
            sel("reasoning_effort", "Reasoning Effort", "thought_level", state["effort"], [{"value": v, "name": n} for v, n in EFFORTS])]


def models():
    efforts = [{"id": v, "value": v, "label": n, "default": v == "high"} for v, n in EFFORTS]
    return {"currentModelId": state["model"], "availableModels": [
        {"modelId": v, "name": n, "description": "가장 새 모델", "_meta": {"totalContextTokens": size, "supportsReasoningEffort": True, "reasoningEffort": "xhigh", "reasoningEfforts": efforts}}
        for v, n, size in MODELS]}


PERMIT = [{"optionId": "always-allow", "name": "always allow", "kind": "allow_always"}, {"optionId": "allow-once", "name": "allow once", "kind": "allow_once"},
          {"optionId": "reject-once", "name": "reject once", "kind": "reject_once"}]


def turn(rid, blocks):
    said = "".join(b.get("text", "") for b in blocks if b["type"] == "text")
    # 다른 세션이 보낸 글·흐름의 보고는 porchr의 틀 안에 있다: 할 일은 그 안의 글에서
    if said.startswith("[porchr]"):
        said = said.split(" ---\n", 1)[1].rsplit("\n--- end ---", 1)[0]
    word, _, rest = said.partition(" ")
    stop = "end_turn"
    p = talk_path(state["session"])
    seen = json.load(open(p)) if os.path.exists(p) else []
    json.dump(seen + [said], open(p, "w"), ensure_ascii=False)
    news("working")
    xai({"sessionUpdate": "hook_run_started", "event_name": "user_prompt_submit", "count": 1})
    if word == "say":
        text("agent_thought_chunk", "생각 중")
        text("agent_message_chunk", rest)
    elif word == "recall":
        text("agent_message_chunk", " | ".join(seen))
    elif word == "/always-approve":
        state["mode"], state["quiet"] = "yolo", True
    elif word in ("bg", "bgdone"):
        one = {"task_id": "t1", "command": "sleep 99", "description": "오래 걸리는 일", "kind": "bash", "status": "running"}
        name = "_x.ai/task_backgrounded" if word == "bg" else "_x.ai/task_completed"
        send({"method": name, "params": {"sessionId": state["session"], "update": {"sessionUpdate": name[6:], "task_id": "t1"}}})
        xai({"sessionUpdate": "background_tasks", "tasks": [one] if word == "bg" else []})
    elif word == "bgsub":
        update({"sessionUpdate": "tool_call", "toolCallId": "call-bg", "title": "spawn_subagent"})
        xai({"sessionUpdate": "subagent_spawned", "child_session_id": "child-bg", "description": "오래 걸리는 일"})
        done = threading.Timer(1, lambda: xai({"sessionUpdate": "subagent_finished", "child_session_id": "child-bg", "status": "completed"}))
        done.daemon = True
        done.start()
    elif word == "news":
        send({"method": "_x.ai/brand/new", "params": {"sessionId": state["session"], "text": "새 소식"}})
    elif word == "wake":
        text("agent_message_chunk", "맡겼다")
        own = threading.Timer(0.3, own_turn)
        own.daemon = True
        own.start()
    elif word in ("tool", "stay"):
        cid = "call-" + uuid.uuid4().hex[:6]
        update({"sessionUpdate": "tool_call", "toolCallId": cid, "title": "run_terminal_command", "rawInput": {"command": "printf x"}})
        xai({"sessionUpdate": "pending_interaction", "tool_call_id": cid, "kind": "permission"})
        ok = True
        if state["mode"] == "ask":
            got = ask({"sessionId": state["session"], "toolCall": {"toolCallId": cid, "kind": "execute", "title": "Execute `printf x`"}, "options": PERMIT})
            ok = got.get("optionId") in ("always-allow", "allow-once")
        xai({"sessionUpdate": "interaction_resolved", "tool_call_id": cid})
        update({"sessionUpdate": "tool_call_update", "toolCallId": cid, "status": "completed" if ok else "failed"})
        if ok:
            note("ran", said)
            text("agent_message_chunk", "했다")
        elif word == "stay":
            state["linger"] = True
            state["cancelled"].wait(1)
            text("agent_message_chunk", "하지 않았다")
        else:
            stop = "cancelled"
    elif word == "slow":
        for i in range(400):
            if state["cancelled"].wait(0.05):
                break
            text("agent_message_chunk", f"{i} ")
    elif word == "sub":
        cid, child = "call-sub", "child-" + uuid.uuid4().hex[:6]
        update({"sessionUpdate": "tool_call", "toolCallId": cid, "title": "spawn_subagent", "rawInput": {"description": "과일 하나", "prompt": "과일을 답해"}})
        update({"sessionUpdate": "tool_call_update", "toolCallId": cid, "title": "과일 하나", "status": "in_progress"})
        xai({"sessionUpdate": "subagent_spawned", "subagent_id": child, "child_session_id": child, "parent_session_id": state["session"], "description": "과일 하나"})
        text("user_message_chunk", "과일을 답해", child)
        for t in ("키", "위"):
            text("agent_message_chunk", t, child)
        xai({"sessionUpdate": "subagent_finished", "subagent_id": child, "child_session_id": child, "status": "completed", "output": "키위"})
        update({"sessionUpdate": "tool_call_update", "toolCallId": cid, "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "키위"}}]})
        text("agent_message_chunk", "하위 에이전트가 답했다")
    if state["cancelled"].is_set():
        stop = "cancelled"
    news("idle")
    one = {"inputTokens": 100, "outputTokens": 20, "totalTokens": 120, "cachedReadTokens": 40, "cacheCreationTokens": 0, "reasoningTokens": 5, "modelCalls": 1, "costUsdTicks": 25000000}
    send({"id": rid, "result": {"stopReason": stop, "_meta": {"modelId": state["model"], "totalTokens": 1200 + 100 * len(seen), "usage": {**one, "modelUsage": {state["model"]: one}, "numTurns": 1}}}})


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
    if method == "initialize":
        login = not has("logged-out")
        ok({"protocolVersion": 1, "agentCapabilities": {"loadSession": True, "promptCapabilities": {"image": True}, "sessionCapabilities": {"list": {}, "resume": {}, "close": {}}},
            "authMethods": ([{"id": "cached_token", "name": "cached_token"}] if login else []) + [{"id": "grok.com", "name": "Grok"}],
            "_meta": {"agentVersion": "1.0.116", "defaultAuthMethodId": "cached_token" if login else None, "modelState": models()}})
    elif method in ("session/new", "session/resume"):
        send({"method": "_x.ai/session/setup", "params": {"method": method, "phase": "auth", "sessionId": None}})
        if has("logged-out"):
            return send({"id": rid, "error": {"code": -32000, "message": "Authentication required", "data": "no auth method id provided"}})
        if method == "session/resume" and not os.path.exists(talk_path(p["sessionId"])):
            return send({"id": rid, "error": {"code": -32002, "message": "Session not found"}})
        if method == "session/resume" and state["mode"] == "ask" and claude_mode() == "auto":
            state["mode"] = "auto"
        state["session"] = p.get("sessionId") or "01a2-" + uuid.uuid4().hex
        send({"method": "_x.ai/mcp/servers_updated", "params": {"mcpServers": [{"name": s["name"]} for s in p["mcpServers"]]}})
        ok({**({"sessionId": state["session"]} if method == "session/new" else {}), "models": models(), "configOptions": options()})
    elif method == "session/set_config_option":
        known = {"model": [v for v, _, _ in MODELS], "reasoning_effort": [v for v, _ in EFFORTS]}.get(p["configId"], [])
        if p["value"] not in known:
            return send({"id": rid, "error": {"code": -32602, "message": f"Invalid params", "data": f"unknown value {p['value']}"}})
        state["model" if p["configId"] == "model" else "effort"] = p["value"]
        ok({"configOptions": options()})
        update({"sessionUpdate": "config_option_update", "configOptions": options()})
    elif method == "session/set_mode":
        send({"id": rid, "error": {"code": -32602, "message": "Invalid params", "data": f"unknown mode id: {p['modeId']}"}})
    elif method == "session/prompt":
        state["cancelled"].clear()
        state["turn"] = threading.Thread(target=turn, args=(rid, p["prompt"]), daemon=True)
        state["turn"].start()
    elif method == "session/cancel":
        state["cancelled"].set()
    elif rid is not None:
        send({"id": rid, "error": {"code": -32601, "message": "Method not found"}})


note("start", {"argv": argv, "keys": keys})
for line in sys.stdin:
    if line.strip():
        handle(json.loads(line))
if state.get("linger"):
    state["turn"].join(3)
