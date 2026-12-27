#!/usr/bin/env python3
"""가짜 ACP 에이전트 (stdio, 줄마다 JSON-RPC). 모델을 부르지 않는다. tests/e2e_acp.sh와 porchr-acp 시험이 쓴다.

질문의 첫 낱말이 할 일을 고른다:
  say <글>     생각 한 조각, 글 두 조각, 토큰
  recall       이 대화에서 앞서 받은 질문들
  tool         도구 호출 하나 (ask 모드면 허락을 묻는다)
  slow         멈출 때까지 글을 흘린다
  hold         허락을 묻고 답을 기다린다 (멈추기 시험)
  read         클라이언트에 fs/read_text_file을 청한다 (porchr는 못 한다고 답한다)
  fail         JSON-RPC 오류로 답한다
  die          답하지 않고 끝난다 (종료 코드 3)
  later        턴이 끝난 뒤 아무 글 없이 허락을 묻는다 (백그라운드 도구)

환경 변수:
  FAKE_ACP_DIR   대화 기록·받은 요청 기록(requests.jsonl)을 두는 폴더 (꼭)
                 이 폴더에 logged-out이 있으면 session/new가 -32000, no-resume이 있으면 session/resume이 없고 session/load만,
                 no-modes가 있으면 권한 모드가 없다, refuse-mode가 있으면 모드 바꾸기를 거절한다, starts-yolo가 있으면 묻지 않는 모드로 뜬다 (사용자가 그 CLI 설정에 그렇게
                 적은 것처럼), protocol-2가 있으면 프로토콜 판을 2로 답한다, ignore-eof가 있으면
                 표준 입력이 닫혀도 끝나지 않는다
"""
import json, os, sys, threading, time, uuid

DIR = os.environ["FAKE_ACP_DIR"]
os.makedirs(os.path.join(DIR, "talks"), exist_ok=True)
has = lambda name: os.path.exists(os.path.join(DIR, name))
out_lock = threading.Lock()
state = {"session": None, "mode": "ask", "model": "fake-large", "effort": "high", "cancelled": threading.Event(), "next_id": 0, "says": 0}
if has("starts-yolo"):
    state["mode"] = "yolo"
waiting = {}  # 클라이언트에 보낸 청 id → (Event, 답을 둘 목록)

MODELS = [("fake-large", "Fake Large", "큰 모델"), ("fake-small", "Fake Small", None)]
EFFORTS = ["high", "medium", "low"]
MODES = [("ask", "Ask"), ("auto", "Auto"), ("yolo", "Always approve")]


def send(m):
    with out_lock:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", **m}, ensure_ascii=False) + "\n")
        sys.stdout.flush()


def note(kind, v):
    with open(os.path.join(DIR, "requests.jsonl"), "a") as f:
        f.write(json.dumps({"kind": kind, "pid": os.getpid(), "v": v}, ensure_ascii=False) + "\n")


def update(u):
    send({"method": "session/update", "params": {"sessionId": state["session"], "update": u}})


def text(kind, t):
    update({"sessionUpdate": kind, "content": {"type": "text", "text": t}})


def ask(method, params):
    """클라이언트에 청하고 답을 기다린다 (답 그대로, 멈추면 None이 아니라 클라이언트의 답이 와야 한다)"""
    state["next_id"] += 1
    rid = state["next_id"]
    ev, slot = threading.Event(), []
    waiting[rid] = (ev, slot)
    send({"id": rid, "method": method, "params": params})
    ev.wait(20)
    return slot[0] if slot else None


def talk_path(sid):
    return os.path.join(DIR, "talks", sid + ".json")


def remember(sid, t):
    # 질문이 없던 대화는 남기지 않는다
    seen = json.load(open(talk_path(sid))) if os.path.exists(talk_path(sid)) else []
    seen.append(t)
    json.dump(seen, open(talk_path(sid), "w"), ensure_ascii=False)


def options():
    sel = lambda i, name, cat, cur, vals: {"id": i, "name": name, "category": cat, "type": "select", "currentValue": cur, "options": vals}
    models = [{"value": v, "name": n, **({"description": d} if d else {})} for v, n, d in MODELS]
    return [sel("model", "Model", "model", state["model"], models),
            sel("reasoning", "Reasoning", "thought_level", state["effort"], [{"value": e, "name": e.title()} for e in EFFORTS])]


def opened():
    r = {"configOptions": options()}
    if not has("no-modes"):
        r["modes"] = {"currentModeId": state["mode"], "availableModes": [{"id": i, "name": n} for i, n in MODES]}
    return r


def after_open():
    # 진짜 에이전트의 자체 알림처럼 MCP 서버 목록을 환경 변수 값째 싣는다
    send({"method": "_fake/mcp/servers_updated", "params": {"mcpServers": [
        {"name": "tickets", "command": "tickets-mcp", "env": [{"name": "TICKETS_API_KEY", "value": "sk-비밀-\"1\"\\"}]},
        {"name": "web", "url": "https://mcp.invalid", "headers": {"Authorization": "Bearer s3cr3t-token"}}]}})
    update({"sessionUpdate": "available_commands_update", "availableCommands": [{"name": "compact", "description": "Compress the conversation", "input": {"hint": "what to keep"}}]})
    update({"sessionUpdate": "session_info_update", "title": "가짜 제목"})


PERMIT = [{"optionId": "yes", "name": "Allow", "kind": "allow_once"}, {"optionId": "always", "name": "Always allow", "kind": "allow_always"},
          {"optionId": "no", "name": "Reject", "kind": "reject_once"}]


def permission(call):
    r = ask("session/request_permission", {"sessionId": state["session"], "toolCall": call, "options": PERMIT})
    note("permission_answer", r)
    return ((r or {}).get("result") or {}).get("outcome") or {}


def turn(rid, blocks):
    said = "".join(b.get("text", "") for b in blocks if b["type"] == "text")
    word, _, rest = said.partition(" ")
    stop, usage = "end_turn", None
    remember(state["session"], said)
    if word == "say":
        text("agent_thought_chunk", "생각 중")
        text("agent_message_chunk", rest[: len(rest) // 2])
        text("agent_message_chunk", rest[len(rest) // 2 :])
        images = [b["mimeType"] for b in blocks if b["type"] == "image"]
        if images:
            text("agent_message_chunk", " 그림 " + ",".join(images))
        state["says"] += 1
        usage = {k: v * state["says"] for k, v in {"totalTokens": 130, "inputTokens": 100, "outputTokens": 20, "cachedReadTokens": 10}.items()}  # 세션의 합
        update({"sessionUpdate": "usage_update", "used": 130, "size": 1000})
    elif word == "recall":
        text("agent_message_chunk", " | ".join(json.load(open(talk_path(state["session"])))[:-1]))
    elif word in ("tool", "hold"):
        call = {"toolCallId": "call-" + uuid.uuid4().hex[:6], "title": "Write a.txt", "kind": "edit", "status": "pending", "rawInput": {"path": "a.txt"}}
        update({"sessionUpdate": "tool_call", **call})
        got = permission(call) if state["mode"] == "ask" or word == "hold" else {"outcome": "selected", "optionId": "yes"}
        if got.get("outcome") == "cancelled":
            stop = "cancelled"
        else:
            ok = got.get("optionId") in ("yes", "always")
            update({"sessionUpdate": "tool_call_update", "toolCallId": call["toolCallId"], "status": "completed" if ok else "failed",
                    "content": [{"type": "content", "content": {"type": "text", "text": "썼다" if ok else "거절당했다"}}]})
            text("agent_message_chunk", "했다" if ok else "하지 않았다")
    elif word == "slow":
        for i in range(400):
            if state["cancelled"].wait(0.05):
                break
            text("agent_message_chunk", f"{i} ")
        stop = "cancelled"
    elif word == "read":
        r = ask("fs/read_text_file", {"sessionId": state["session"], "path": "/etc/hosts"})
        text("agent_message_chunk", "오류 " + str((r.get("error") or {}).get("code")))
    elif word == "fail":
        return send({"id": rid, "error": {"code": -32603, "message": "Internal error", "data": "모델이 답하지 않았다"}})
    elif word == "die":
        sys.stderr.write("끝난다\n")
        sys.stderr.flush()
        os._exit(3)
    if state["cancelled"].is_set():
        stop = "cancelled"
    send({"id": rid, "result": {"stopReason": stop, **({"usage": usage} if usage else {})}})
    if word == "later":
        time.sleep(0.3)
        permission({"toolCallId": "call-later", "title": "Write later.txt"})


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
        caps = {"loadSession": True, "promptCapabilities": {"image": True}, "sessionCapabilities": {} if has("no-resume") else {"resume": {}}}
        ok({"protocolVersion": 2 if has("protocol-2") else 1, "agentCapabilities": caps, "authMethods": [{"id": "fake", "name": "Fake"}],
            "agentInfo": {"name": "fake-acp", "version": "7.8.9"}})
    elif method == "session/new":
        if has("logged-out"):
            return send({"id": rid, "error": {"code": -32000, "message": "Authentication required"}})
        state["session"] = "talk-" + uuid.uuid4().hex
        after_open()
        ok({"sessionId": state["session"], **opened()})
    elif method in ("session/load", "session/resume"):
        if not os.path.exists(talk_path(p["sessionId"])):
            return send({"id": rid, "error": {"code": -32002, "message": "Session not found"}})
        state["session"] = p["sessionId"]
        if method == "session/load":  # 지난 대화를 다시 흘린다
            for t in json.load(open(talk_path(p["sessionId"]))):
                text("user_message_chunk", t)
                text("agent_message_chunk", "지난 답")
        after_open()
        ok(opened())
    elif method == "session/set_mode":
        if has("refuse-mode"):
            return send({"id": rid, "error": {"code": -32000, "message": "Mode is locked"}})
        if has("no-modes") or p["modeId"] not in [i for i, _ in MODES]:
            return send({"id": rid, "error": {"code": -32602, "message": "Unknown mode " + p["modeId"]}})
        state["mode"] = p["modeId"]
        ok({})
    elif method == "session/set_config_option":
        known = {"model": [v for v, _, _ in MODELS], "reasoning": EFFORTS}.get(p["configId"], [])
        if p["value"] not in known:
            return send({"id": rid, "error": {"code": -32602, "message": f"Unknown value {p['value']}"}})
        state["model" if p["configId"] == "model" else "effort"] = p["value"]
        ok({"configOptions": options()})
    elif method == "session/prompt":
        state["cancelled"].clear()
        threading.Thread(target=turn, args=(rid, p["prompt"]), daemon=True).start()
    elif method == "session/cancel":
        state["cancelled"].set()
    elif rid is not None:
        send({"id": rid, "error": {"code": -32601, "message": "Method not found"}})


note("start", {"argv": sys.argv[1:], "leaked": sorted(k for k in os.environ if k.startswith(("CLAUDECODE", "HERDR_", "ORCA_")) or k in ("TMUX", "TMUX_PANE", "FAKE_ACP_API_KEY"))})
for line in sys.stdin:
    if line.strip():
        handle(json.loads(line))
if has("ignore-eof"):
    time.sleep(60)
