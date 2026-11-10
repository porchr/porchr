#!/usr/bin/env -S python3 -I
"""porchr 시험용 가짜 claude (P0에서 옮김). 사용량 없이 코어를 끝까지 돌려 보려고 쓴다.

- 녹화 파일(PORCHR_FAKE_FIXTURE)의 턴을 차례로 다시 낸다. user 메시지 하나 = 녹화의 다음 턴
- 녹화에 control_request가 있으면, 그 뒤는 control_response를 받은 다음에 낸다
- 턴 도중 interrupt를 받으면 진짜 claude처럼 끝낸다: 기다리던 권한 요청은 control_cancel_request로 거두고,
  control_response와 result(error_during_execution, aborted_streaming)를 낸다
- `--prompt-suggestions true`로 띄웠고 PORCHR_FAKE_SUGGESTION이 있으면 턴마다 끝에 그 글로 prompt_suggestion을 낸다
- 제어 요청 initialize에는 같은 폴더의 `control_initialize.jsonl`에 녹화된 답(슬래시 명령 목록)으로 답한다
- `--mcp-config`의 stdio 서버(porchr MCP)를 진짜 claude처럼 띄워 initialize·tools/list를 한다. 제어 요청 mcp_status에는
  그 서버를 connected로 답한다. PORCHR_FAKE_MCP_CALLS(JSON 목록 `[{"name": "board_add", "arguments": {...}}]`)가 있으면
  첫 턴 앞에 차례로 부른다: assistant tool_use를 내고, 곧바로 tools/call(`_meta."claudecode/toolUseId"`)을 하고, tool_result를 낸다
- 줄 사이 간격: PORCHR_FAKE_DELAY (초, 기본 0.002)
- PORCHR_FAKE_STDERR가 있으면 띄우자마자 그 글을 표준 에러에 한 줄 쓴다 (코어가 agent_output으로 보이는지, ADR-0023)
- 받은 argv를 PORCHR_FAKE_ARGV_LOG에, 막혀야 할 환경 변수가 새어 들어왔으면 PORCHR_FAKE_ENV_LOG에 남긴다
- 표준 출력에 쓴 줄을 PORCHR_FAKE_OUT_LOG에 그대로 남긴다 (원본이 바이트까지 같은지, ADR-0031)
- PORCHR_FAKE_ACCOUNT_EMAIL이 있으면 initialize 답의 계정 이메일을 그것으로 (라벨·색인에 베끼지 않는지, ADR-0031)
- 제어 요청 get_settings에는 진짜처럼 `applied.effort`가 든 답을 한다 (값은 PORCHR_FAKE_EFFORT, 기본 high).
  user 메시지가 `/effort 값`이면 녹화의 턴을 쓰지 않고 진짜처럼 effort를 바꾸고 로컬 명령 답·result를 낸다 (로드맵 8b3)
- PORCHR_FAKE_ODD_LINES가 있으면 띄우자마자 표준 출력에 UTF-8이 아닌 줄·빈 줄·CRLF 줄, 표준 에러에 UTF-8이 아닌 줄을 쓴다 (검토 R8)
- 진짜처럼 내는 줄의 `session_id`는 argv의 대화 id(`--session-id`·`--resume`)다 (녹화의 id가 아니라)
- user 메시지가 `/clear`(`/reset`·`/new`)이면 녹화의 턴을 쓰지 않고 진짜처럼 새 대화를 연다 (ADR-0033, Claude Code 2.1.319 녹화 모양):
  `conversation_reset`(앞 id) → `background_tasks_changed`(앞 id) → `SessionStart:clear` 훅·`init`·`result`(새 id). 그 뒤 줄은 새 id.
  그 뒤 첫 턴 앞에 PORCHR_FAKE_MCP_CALLS_AFTER_CLEAR(모양은 PORCHR_FAKE_MCP_CALLS와 같다)를 부른다
"""
import json
import os
import queue
import uuid
import subprocess
import sys
import threading
import time

BLOCKED_PREFIXES = ("CLAUDE", "ANTHROPIC", "HERDR_", "ORCA_")
BLOCKED_KEYS = ("TMUX", "TMUX_PANE")
DELAY = float(os.environ.get("PORCHR_FAKE_DELAY", "0.002"))
inbox = queue.Queue()


def log_start():
    argv_log = os.environ.get("PORCHR_FAKE_ARGV_LOG")
    if argv_log:
        with open(argv_log, "a", encoding="utf-8") as f:
            f.write(json.dumps(sys.argv[1:], ensure_ascii=False) + "\n")
    env_log = os.environ.get("PORCHR_FAKE_ENV_LOG")
    if env_log:
        leaked = sorted(k for k in os.environ if k.startswith(BLOCKED_PREFIXES) or k in BLOCKED_KEYS)
        with open(env_log, "a", encoding="utf-8") as f:
            f.write(json.dumps(leaked) + "\n")


def load_turns(path):
    turns, cur = [], None
    with open(path, encoding="utf-8") as f:
        for line in f:
            r = json.loads(line)
            m = r.get("msg") or {}
            if r.get("dir") == "in" and m.get("type") == "user":
                cur = []
                turns.append(cur)
            elif r.get("dir") == "out" and cur is not None:
                cur.append(m)
    return turns


def stdin_reader():
    for line in sys.stdin:
        line = line.strip()
        if line:
            try:
                inbox.put(json.loads(line))
            except json.JSONDecodeError:
                pass
    inbox.put(None)


OUT_LOG = os.environ.get("PORCHR_FAKE_OUT_LOG")


def argv_session():
    for flag in ("--session-id", "--resume"):
        if flag in sys.argv:
            return sys.argv[sys.argv.index(flag) + 1]
    return "fake"


# 지금 대화 id (진짜 claude는 /clear 뒤 같은 프로세스에서 새 id를 쓴다)
SESSION = [argv_session()]


def out(m):
    if "session_id" in m:
        m = {**m, "session_id": SESSION[0]}
    line = json.dumps(m, ensure_ascii=False)
    if OUT_LOG:
        with open(OUT_LOG, "a", encoding="utf-8") as f:
            f.write(line + "\n")
    sys.stdout.write(line + "\n")
    sys.stdout.flush()


def is_interrupt(m):
    return m.get("type") == "control_request" and (m.get("request") or {}).get("subtype") == "interrupt"


def interrupted(m, pending_request_id=None):
    if pending_request_id:
        out({"type": "control_cancel_request", "request_id": pending_request_id})
    out({"type": "control_response",
         "response": {"subtype": "success", "request_id": m.get("request_id"), "response": {"still_queued": []}}})
    out({"type": "result", "subtype": "error_during_execution", "is_error": True, "stop_reason": None,
         "terminal_reason": "aborted_streaming", "errors": ["가짜 claude: 중단됨"]})


def play(turn):
    """한 턴을 낸다. 끝까지 냈으면 True, stdin이 닫혔으면 False"""
    for msg in turn:
        while True:
            try:
                m = inbox.get_nowait()
            except queue.Empty:
                break
            if m is None:
                return False
            if is_interrupt(m):
                interrupted(m)
                return True
        out(msg)
        time.sleep(DELAY)
        if msg.get("type") == "control_request":
            while True:
                m = inbox.get()
                if m is None:
                    return False
                if m.get("type") == "control_response":
                    break
                if is_interrupt(m):
                    interrupted(m, msg.get("request_id"))
                    return True
    return True


class Mcp:
    """--mcp-config의 stdio 서버 하나 (진짜 claude처럼 initialize → initialized → tools/list)"""

    def __init__(self, name, cfg):
        self.name = name
        self.proc = subprocess.Popen([cfg["command"], *cfg.get("args", [])], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.next_id = 0
        self.request("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "fake-claude", "version": "0"}})
        self.notify("notifications/initialized")
        self.tools = [t["name"] for t in self.request("tools/list", {})["result"]["tools"]]

    def notify(self, method):
        self.proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": method}) + "\n")
        self.proc.stdin.flush()

    def request(self, method, params):
        self.next_id += 1
        self.proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params}, ensure_ascii=False) + "\n")
        self.proc.stdin.flush()
        return json.loads(self.proc.stdout.readline())


def start_mcp():
    """argv의 --mcp-config(인라인 JSON)에 든 서버를 띄운다"""
    if "--mcp-config" not in sys.argv:
        return []
    cfg = json.loads(sys.argv[sys.argv.index("--mcp-config") + 1])
    return [Mcp(name, c) for name, c in cfg.get("mcpServers", {}).items()]


def clear_conversation(m):
    """/clear: 진짜 Claude Code 2.1.319처럼 새 대화를 연다 (같은 프로세스, 새 id)"""
    old, new = SESSION[0], str(uuid.uuid4())
    reset = str(uuid.uuid4())
    out({"type": "conversation_reset", "new_conversation_id": reset, "uuid": reset, "trigger": "clear", "session_id": old})
    out({"type": "system", "subtype": "background_tasks_changed", "tasks": [], "uuid": str(uuid.uuid4()), "session_id": old})
    SESSION[0] = new
    out({"type": "system", "subtype": "hook_started", "hook_id": "h1", "hook_name": "SessionStart:clear", "hook_event": "SessionStart", "uuid": str(uuid.uuid4()), "session_id": new})
    out({"type": "system", "subtype": "hook_response", "hook_id": "h1", "hook_name": "SessionStart:clear", "hook_event": "SessionStart", "output": "", "stdout": "", "stderr": "", "exit_code": 0, "outcome": "success", "uuid": str(uuid.uuid4()), "session_id": new})
    out({"type": "system", "subtype": "init", "cwd": os.getcwd(), "session_id": new, "tools": [], "mcp_servers": [], "model": "claude-fake", "permissionMode": "default", "slash_commands": [], "apiKeySource": "none", "claude_code_version": "fake"})
    out({"type": "result", "subtype": "success", "is_error": False, "duration_ms": 1, "num_turns": 0, "result": "", "stop_reason": None, "session_id": new, "total_cost_usd": 0, "usage": {"input_tokens": 0, "output_tokens": 0}})


def mcp_calls(servers, turn_no, env="PORCHR_FAKE_MCP_CALLS"):
    """PORCHR_FAKE_MCP_CALLS를 진짜 claude처럼 부른다: tool_use를 내자마자 tools/call (코어가 둘이 엇갈려 닿아도 맞춰야 한다)"""
    calls = json.loads(os.environ.get(env) or "[]")
    by_name = {s.name: s for s in servers}
    for i, c in enumerate(calls):
        server_name = c.get("server", "porchr")
        s = by_name.get(server_name)
        if s is None:
            continue
        tid = f"toolu_fake_{turn_no}_{i}"
        out({"type": "assistant", "message": {"id": f"msg_fake_{turn_no}_{i}", "role": "assistant", "model": "fake",
             "content": [{"type": "tool_use", "id": tid, "name": f"mcp__{server_name}__{c['name']}", "input": c["arguments"]}]},
             "parent_tool_use_id": None, "session_id": "fake"})
        r = s.request("tools/call", {"name": c["name"], "arguments": c["arguments"], "_meta": {"claudecode/toolUseId": tid}})
        res = r.get("result") or {}
        out({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tid,
             "content": res.get("content", []), "is_error": bool(res.get("isError"))}]}, "parent_tool_use_id": None, "session_id": "fake"})
        time.sleep(DELAY)


def initialize_response(fixture):
    """녹화된 initialize 답. 없으면 빈 목록"""
    path = os.path.join(os.path.dirname(fixture), "control_initialize.jsonl")
    try:
        with open(path, encoding="utf-8") as f:
            for line in f:
                m = json.loads(line).get("msg") or {}
                r = (m.get("response") or {}).get("response")
                if m.get("type") == "control_response" and isinstance(r, dict) and "commands" in r:
                    email = os.environ.get("PORCHR_FAKE_ACCOUNT_EMAIL")
                    if email and isinstance(r.get("account"), dict):
                        r["account"]["email"] = email
                    return r
    except OSError:
        pass
    return {"commands": []}


def main():
    log_start()
    if os.environ.get("PORCHR_FAKE_ODD_LINES"):
        sys.stdout.flush()
        sys.stdout.buffer.write(b'\xff\xfe broken\n\n{"type":"x_crlf"}\r\n')
        sys.stdout.buffer.flush()
        sys.stderr.buffer.write(b"\xc3\n")
        sys.stderr.buffer.flush()
    if os.environ.get("PORCHR_FAKE_STDERR"):
        sys.stderr.write(os.environ["PORCHR_FAKE_STDERR"] + "\n")
        sys.stderr.flush()
    fixture = os.environ["PORCHR_FAKE_FIXTURE"]
    turns = load_turns(fixture)
    servers = start_mcp()
    threading.Thread(target=stdin_reader, daemon=True).start()
    effort = [os.environ.get("PORCHR_FAKE_EFFORT", "high")]
    k = 0
    after_clear = False
    while True:
        m = inbox.get()
        if m is None:
            return
        text = str((m.get("message") or {}).get("content", "")) if m.get("type") == "user" else ""
        if text.split()[:1] in (["/clear"], ["/reset"], ["/new"]):
            clear_conversation(m)
            after_clear = True
        elif m.get("type") == "user" and text.startswith("/effort "):
            effort[0] = m["message"]["content"].split()[1]
            out({"type": "assistant", "message": {"id": "fake-effort", "role": "assistant", "content": [{"type": "text", "text": f"Set effort level to {effort[0]} (this session only)"}]}})
            out({"type": "result", "subtype": "success", "is_error": False, "num_turns": 0, "result": f"Set effort level to {effort[0]} (this session only)"})
        elif m.get("type") == "user":
            if k >= len(turns):
                out({"type": "result", "subtype": "error_during_execution", "is_error": True,
                     "result": "가짜 claude: 녹화에 턴이 더 없다"})
                continue
            if k == 0:
                mcp_calls(servers, k)
            if after_clear:
                after_clear = False
                mcp_calls(servers, 100 + k, "PORCHR_FAKE_MCP_CALLS_AFTER_CLEAR")
            if not play(turns[k]):
                return
            k += 1
            sug = os.environ.get("PORCHR_FAKE_SUGGESTION")
            if sug and "--prompt-suggestions" in sys.argv:
                out({"type": "prompt_suggestion", "suggestion": sug, "uuid": "fake", "session_id": "fake"})
        elif is_interrupt(m):
            out({"type": "control_response",
                 "response": {"subtype": "success", "request_id": m.get("request_id"), "response": {"still_queued": []}}})
        elif m.get("type") == "control_request" and (m.get("request") or {}).get("subtype") == "mcp_status":
            out({"type": "control_response", "response": {"subtype": "success", "request_id": m.get("request_id"),
                 "response": {"mcpServers": [{"name": s.name, "status": "connected"} for s in servers]}}})
        elif m.get("type") == "control_request" and (m.get("request") or {}).get("subtype") == "get_settings":
            out({"type": "control_response", "response": {"subtype": "success", "request_id": m.get("request_id"), "response": {
                "effective": {"model": "opus"}, "sources": [{"source": "userSettings", "settings": {"model": "opus"}}],
                "applied": {"model": "claude-opus-fake", "effort": effort[0], "advisor": None}}}})
        elif m.get("type") == "control_request" and (m.get("request") or {}).get("subtype") == "initialize":
            out({"type": "control_response",
                 "response": {"subtype": "success", "request_id": m.get("request_id"), "response": initialize_response(fixture)}})


main()
