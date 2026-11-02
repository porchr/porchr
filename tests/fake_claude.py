#!/usr/bin/env -S python3 -I
"""porchr 시험용 가짜 claude (P0에서 옮김). 사용량 없이 코어를 끝까지 돌려 보려고 쓴다.

- 녹화 파일(PORCHR_FAKE_FIXTURE)의 턴을 차례로 다시 낸다. user 메시지 하나 = 녹화의 다음 턴
- 녹화에 control_request가 있으면, 그 뒤는 control_response를 받은 다음에 낸다
- 턴 도중 interrupt를 받으면 진짜 claude처럼 끝낸다: 기다리던 권한 요청은 control_cancel_request로 거두고,
  control_response와 result(error_during_execution, aborted_streaming)를 낸다
- 줄 사이 간격: PORCHR_FAKE_DELAY (초, 기본 0.002)
- 받은 argv를 PORCHR_FAKE_ARGV_LOG에, 막혀야 할 환경 변수가 새어 들어왔으면 PORCHR_FAKE_ENV_LOG에 남긴다
"""
import json
import os
import queue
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


def out(m):
    sys.stdout.write(json.dumps(m, ensure_ascii=False) + "\n")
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


def main():
    log_start()
    turns = load_turns(os.environ["PORCHR_FAKE_FIXTURE"])
    threading.Thread(target=stdin_reader, daemon=True).start()
    k = 0
    while True:
        m = inbox.get()
        if m is None:
            return
        if m.get("type") == "user":
            if k >= len(turns):
                out({"type": "result", "subtype": "error_during_execution", "is_error": True,
                     "result": "가짜 claude: 녹화에 턴이 더 없다"})
                continue
            if not play(turns[k]):
                return
            k += 1
        elif is_interrupt(m):
            out({"type": "control_response",
                 "response": {"subtype": "success", "request_id": m.get("request_id"), "response": {"still_queued": []}}})


main()
