#!/bin/bash
# 실제 Claude Code 맞대기 시험: 깔린 claude로 porchr 코어를 끝에서 끝으로 돌려, porchr가 기대는 Claude Code 동작(문서에 다 적히지 않은
# 제어 요청·실행 인자·되돌림·기록 모양)이 지금 판에서도 그런지, 가짜 claude(tests/fake_claude.py 머리 주석)의 가정과 맞는지 본다.
# 가짜는 진짜를 흉내 낸 것이라, Claude Code가 판을 올리며 바뀌면 e2e_fake.sh는 그대로 지나가고 진짜에서만 어긋난다.
#
# - 구독 사용량을 쓴다: 사람이 직접 돌릴 때만 (e2e_fake.sh·CI는 부르지 않는다). Claude Code를 올린 뒤, 공개·릴리스 전 점검 때.
#   끝에 실제 claude 프로세스 수, 턴(result) 수, API 요청 수(대화 기록의 api-request 줄), 세션 제목 묻기 수를 적는다
# - 모델은 haiku·effort low (시험 설정 파일 [claude] default_model·default_effort). spec 장면은 잠깐 sonnet·medium, rewind 장면은 sonnet·high
#   (글을 쓰기 전에 오래 생각해야 그사이 멈출 수 있다)
# - 장면 하나가 어긋나도 나머지를 돌린다 (돌 때마다 사용량이 든다). 어긋난 것을 끝에 모아 보이고 종료 코드 1
# - 시험 코어는 임시 폴더의 소켓·상태 폴더·설정 파일로 띄운다 (사용자 코어·porchr 설정을 건드리지 않는다). claude는 사용자 HOME 그대로다
#   (로그인이 거기 있다): Claude Code가 대화 기록을 ~/.claude/projects/<시험 폴더에서 지은 이름>/에 쓴다. 다 지나면 그 폴더들과 임시 폴더를
#   지우고, 어긋나면 남긴다 (끝에 자리를 적는다). 사용자 Claude 설정 파일(~/.claude/settings.json·settings.local.json)이 시험 앞뒤로 같은지 본다
# - Claude Code 세션 안에서 돌려도 된다: CLAUDE*·ANTHROPIC*·TMUX·TMUX_PANE을 빼고 시작한다
#
# 장면 (이름을 주면 그것만, 차례는 아래):
#   spec     세션 agent spec: 띄울 때 --model·--effort, 쉴 때 바꾸면 set_model → apply_flag_settings → get_settings와 알린 값, 첫 턴 뒤
#            set_model의 /model 기록 줄, 턴 중에 바꾸면 그 턴 끝에, 거절(모르는 모델)·막기(모르는 effort), 이어 띄울 때.
#            실제로 API에 간 모델·effort를 대화 기록의 api-request 줄로 맞댄다
#   mode     권한 모드: porchr mode의 다음 모드 차례·건너뛰기·모르는 모드·manual 이름, 이어 띄울 때(porchr가 바꾼 모드를 넘김 / 정한 모드가
#            없으면: plan은 Claude Code가 대화 기록에서 이음, 턴 없이 바꾼 모드와 acceptEdits·manual로 턴이 돈 모드는 porchr가 넘김),
#            늘 넘기는 --allow-dangerously-skip-permissions(다음 모드는 bypass를 건너뛰고, 이름을 주면 manual로 정한 세션도 bypass로),
#            bypass로 정한 세션을 바꾼 모드로 이어 띄움, 정한 모드가 있어도 닫은 사이 porchr 밖에서 바꾼 모드로 이어
#            띄움 (porchr 밖의 claude -p: CLAUDE_CODE_ENTRYPOINT=cli는 -p에서 sdk-cli가 된다, 그래서 밖의 줄은 다른 이름으로), 다시 붙이는
#            옛 permission-mode 줄은 턴 안에서만 (닫을 때는 last-prompt·cost-state뿐: 2.1.335)
#   title    세션 제목(generate_session_title: 답 모양, 짧은 질문의 null), rename_session이 ~/.claude/sessions/<pid>.json의 name과 대화 기록에
#   files    @ 후보: 빈 글 file_suggestions 답의 cwd가 에이전트 셸의 cd를 따라가나, 절대 경로 @(작업 폴더 밖도)를 펼치나
#   history  porchr 밖 대화: 목록(agent-sessions), 다른 곳에서 열림(sessions/<pid>.json), fork 이어받기(export_conversation 앞 대화,
#            --resume --fork-session --session-id), 이어받기(--resume), porchr fork
#   usage    rate_limit_event → 구독 사용량 (porchr usage)
#   rewind   멈춘 턴 되감기: 되돌림 uuid로 rewind_conversation, turn_rewound, 다음 턴이 그 글을 모른다 (닫고 이어 띄운 뒤에도),
#            export_conversation은 되감은 갈래만, 첫 글을 되감은 대화의 목록 첫 글
#   bg       백그라운드 작업: 턴이 끝나도 세션 목록의 backgroundTaskCount가 남고(그 턴은 사용자가 연 턴, 끝 까닭이 있다), 작업이 끝나면
#            0으로 쉰다. 작업 끝 알림을 받아 claude가 스스로 연 턴이 있으면 그 턴은 agent
#   bgsub    main이 띄운 sub가 백그라운드 작업을 남기고 턴을 끝낸다: 첫 보고에 남은 작업 수, 작업이 끝나 sub가 스스로 연 턴의 끝도 main에 (#106)
#   peer     다른 Claude 세션이 SendMessage로 보낸 글: 되돌림 origin.kind = "peer", command_lifecycle. PORCHR_REAL_PEER=1일 때만 (보내는
#            claude가 이 컴퓨터의 Claude 세션 목록을 보고 이름으로 고른다: 사용자의 다른 세션이 그 목록에 있다)
#
# 실행: cargo build && bash tests/real_claude.sh [장면 …]   (다른 바이너리는 PORCHR_BIN=…, 다른 claude는 PORCHR_CLAUDE_BIN=…)
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${PORCHR_BIN:-$ROOT/target/debug/porchr}"
ALL_SCENES=(spec mode title files history usage rewind bg bgsub peer)
SCENES=("$@")
[ ${#SCENES[@]} = 0 ] && SCENES=("${ALL_SCENES[@]}")
for s in "${SCENES[@]}"; do
  [[ " ${ALL_SCENES[*]} " == *" $s "* ]] || { echo "모르는 장면: $s (${ALL_SCENES[*]})"; exit 2; }
done

# 다른 Claude Code 세션·tmux 안에서 돌려도 자식 claude가 그 환경을 물려받지 않게 (코어도 빼지만 이 스크립트가 바로 띄우는 claude도 있다)
for v in $(compgen -e); do
  case "$v" in CLAUDE*|ANTHROPIC*) unset "$v" ;; esac
done
unset TMUX TMUX_PANE
CLAUDE_BIN="${PORCHR_CLAUDE_BIN:-$(command -v claude || true)}"
[ -x "$CLAUDE_BIN" ] || { echo "claude가 없다 (PATH, PORCHR_CLAUDE_BIN)"; exit 2; }
[ -x "$BIN" ] || { echo "porchr가 없다: $BIN (cargo build)"; exit 2; }
command -v timeout > /dev/null || { echo "timeout이 없다 (macOS: brew install coreutils)"; exit 2; }
export PORCHR_CLAUDE_BIN="$CLAUDE_BIN"
# 코어가 뜰 때의 확인이 사용자의 grok·agy를 띄우지 않게 (e2e_grok.sh·e2e_antigravity.sh가 본다)
export PORCHR_GROK_BIN=/no-such-dir/grok PORCHR_ANTIGRAVITY_BIN=/no-such-dir/agy
CLAUDE_HOME="$HOME/.claude"

. "$ROOT/tests/test_tmp.sh"
TMP="$(test_tmp_new porchr-real "$BIN")"
SANDBOX="$TMP/sandbox"; mkdir -p "$SANDBOX"
export PORCHR_SOCKET="$TMP/core.sock" PORCHR_STATE_DIR="$TMP/state" PORCHR_DATA_DIR="$TMP/data" PORCHR_CONFIG="$TMP/config.toml"
printf '[claude]\ndefault_model = "haiku"\ndefault_effort = "low"\n' > "$PORCHR_CONFIG"
# Claude Code가 이 시험의 대화 기록을 쓰는 폴더 이름의 앞부분 (실제 경로 → 영문·숫자 밖의 글자마다 -)
PROJECT_PREFIX="$(python3 -I -c 'import os,re,sys; print(re.sub(r"[^A-Za-z0-9]", "-", os.path.realpath(sys.argv[1])))' "$SANDBOX")"

FAILED=()
SCENE=""
RAW_PROCS=0
RAW_TURNS=0
ok() { echo "  ok    $*"; }
bad() { echo "  FAIL  $*"; FAILED+=("[$SCENE] $*"); }
note() { echo "  note  $*"; }
# expect <설명> <파이썬 식: j는 JSON 값, re 쓸 수 있다> <JSON 글>
expect() {
  if python3 -I -c 'import json, re, sys; j = json.loads(sys.argv[2]); sys.exit(0 if eval(sys.argv[1], {"j": j, "re": re}) else 1)' "$2" "$3" 2>/dev/null; then
    ok "$1"
  else
    bad "$1: $(cut -c1-600 <<<"$3")"
  fi
}
# 같은 값인가 (JSON)
same() { python3 -I -c 'import json,sys; sys.exit(0 if json.loads(sys.argv[1]) == json.loads(sys.argv[2]) else 1)' "$1" "$2" 2>/dev/null; }
# wait_for <번수> <조건 글>: 0.2초마다 (조건은 부른 쪽의 변수를 쓴다: 여기서 지역 변수를 두지 않는다)
wait_for() { for _ in $(seq "$1"); do eval "$2" && return 0; sleep 0.2; done; return 1; }
rc() { python3 -I "$TMP/rc.py" "$@"; }
# 질문을 보내고 턴이 끝날 때까지 (3분까지). 출력은 사람이 읽는 글
# 질문을 보내고 턴 끝까지 기다려 에이전트의 글만 낸다 (사람이 읽는 출력에는 "> 질문" 줄이 들어 질문 속 낱말에도 맞는다)
ask() {
  timeout 180 "$BIN" prompt "$1" "$2" --wait --json 2>&1 | python3 -I -c '
import json, sys
text, other = [], []
for l in sys.stdin:
    try:
        e = json.loads(l)
    except ValueError:
        other.append(l.strip())
        continue
    if isinstance(e, dict) and e.get("kind") == "agent_message_chunk":
        c = e.get("payload", {}).get("content") or {}
        if c.get("type") == "text":
            text.append(c.get("text", ""))
print("".join(text).strip() or "(에이전트 글 없음) " + " | ".join(o for o in other if o)[:300])'
}
# 에이전트의 답이 그 한 낱말인가 (대소문자·문장 부호·빈칸은 보지 않는다)
answer_is() { [ "$(tr -d '[:punct:][:space:]' <<<"$1" | tr '[:upper:]' '[:lower:]')" = "$2" ]; }
scene_dir() { mkdir -p "$SANDBOX/$1"; echo "$SANDBOX/$1"; }
settings_sum() { for f in "$CLAUDE_HOME/settings.json" "$CLAUDE_HOME/settings.local.json"; do [ -e "$f" ] && shasum -a 256 "$(python3 -I -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$f")" || echo "없음 $f"; done; }

cleanup() {
  "$BIN" stop >/dev/null 2>&1 || true
  [ -n "${HOLD_PID:-}" ] && kill "$HOLD_PID" 2>/dev/null
  if [ "${REAL_PASSED:-}" = 1 ] && [ -n "${PROJECT_PREFIX:-}" ]; then
    for d in "$CLAUDE_HOME/projects/$PROJECT_PREFIX"*; do
      [ -d "$d" ] && rm -rf "$d"
    done
  else
    echo "남긴 것: $TMP, $CLAUDE_HOME/projects/$PROJECT_PREFIX*"
  fi
  test_tmp_done "$TMP" "${REAL_PASSED:-}"
}
trap cleanup EXIT

# 읽기 도우미: 세션·이벤트·원본·Claude Code 대화 기록 (porchr CLI와 코어 소켓으로 읽는다)
cat > "$TMP/rc.py" <<'PY'
import glob, json, os, socket, subprocess, sys, time

BIN = os.environ.get("PORCHR_BIN_PATH")
CLAUDE_HOME = os.path.expanduser("~/.claude")


def rpc(method, params):
    s = socket.socket(socket.AF_UNIX)
    s.connect(os.environ["PORCHR_SOCKET"])
    s.settimeout(60)
    for i, (m, p) in enumerate([("core.hello", {"client": "real-claude", "version": "0", "protocol": 1}), (method, params)], 1):
        s.sendall((json.dumps({"jsonrpc": "2.0", "id": i, "method": m, "params": p}) + "\n").encode())
    buf = b""
    while True:
        chunk = s.recv(65536)
        if not chunk:
            raise SystemExit("코어가 끊었다")
        buf += chunk
        while b"\n" in buf:
            line, buf = buf.split(b"\n", 1)
            m = json.loads(line)
            if m.get("id") == 2:
                return m


def info(sid):
    for i in rpc("session.list", {})["result"]:
        if i["sessionId"] == sid or i["sessionId"].startswith(sid):
            return i
    raise SystemExit(f"세션이 없다: {sid}")


def events(sid):
    out = subprocess.run([BIN, "events", sid], capture_output=True, text=True, check=True).stdout
    return [json.loads(l) for l in out.splitlines() if l.strip()]


REMOVED_COUNTS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "removed-counts.jsonl")


def session_counts(sid):
    """그 세션의 claude 프로세스(agent_launch)·턴(원본 result)·제목 묻기 수"""
    turns = titles = 0
    for r in raw(sid):
        m = r.get("msg")
        if not isinstance(m, dict):
            continue
        if r.get("dir") == "out" and m.get("type") == "result":
            turns += 1
        if r.get("dir") == "in" and m.get("type") == "control_request" and m["request"].get("subtype") == "generate_session_title":
            titles += 1
    return {"processes": len(launches(sid)), "turns": turns, "titles": titles}


def raw(sid):
    out = subprocess.run([BIN, "raw", sid], capture_output=True, text=True, check=True).stdout
    rows = []
    for l in out.splitlines():
        try:
            rows.append(json.loads(l))
        except ValueError:
            pass
    return rows


def launches(sid):
    return [e["payload"] for e in events(sid) if e["kind"] == "agent_launch"]


def launch_view(l):
    return {"resume": l.get("resume"), "groups": {a["group"]: [a["args"], a.get("origin")] for a in l["args"] if a["group"] not in ("mcp_config", "allowed_tools", "run")}}


def state(sid):
    st = {}
    for e in events(sid):
        if e["kind"] == "session_state":
            st.update({k: v for k, v in e["payload"].items() if v is not None})
    return st


def transcript(agent_id):
    hits = glob.glob(os.path.join(CLAUDE_HOME, "projects", "*", agent_id + ".jsonl"))
    return hits[0] if hits else None


def api_requests(agent_id):
    path = transcript(agent_id)
    if not path:
        return []
    out = []
    for l in open(path, encoding="utf-8"):
        if '"api-request"' not in l:
            continue
        d = json.loads(l)
        if d.get("type") == "api-request":
            p = d.get("params") or {}
            out.append([p.get("model"), (p.get("output_config") or {}).get("effort"), d.get("querySource")])
    return out


def pid_json(agent_id):
    for f in glob.glob(os.path.join(CLAUDE_HOME, "sessions", "*.json")):
        try:
            d = json.load(open(f, encoding="utf-8"))
        except (OSError, ValueError):
            continue
        if d.get("sessionId") == agent_id:
            pid = d.get("pid")
            try:
                os.kill(pid, 0)
            except (OSError, TypeError):
                continue
            return d
    return None


def control_seq(sid, subtypes, since=0):
    """원본 in·out의 차례: 제어 요청(그 subtype)과 답, user 글, result. since: 그 줄 수부터"""
    seq, rows = [], raw(sid)
    asked = {}
    for r in rows[since:]:
        m = r.get("msg")
        if not isinstance(m, dict):
            continue
        if r.get("dir") == "in" and m.get("type") == "control_request" and m["request"].get("subtype") in subtypes:
            req = m["request"]
            asked[m.get("request_id")] = req["subtype"]
            arg = req.get("model") if req["subtype"] == "set_model" else (req.get("settings") or {}).get("effortLevel") if req["subtype"] == "apply_flag_settings" else req.get("mode")
            seq.append(req["subtype"] + (f"={arg}" if arg is not None else ""))
        elif r.get("dir") == "out" and m.get("type") == "control_response" and (m.get("response") or {}).get("request_id") in asked:
            resp = m["response"]
            seq.append(f"<{asked[resp['request_id']]}:{resp.get('subtype')}>")
        elif r.get("dir") == "in" and m.get("type") == "user":
            seq.append("user")
        elif r.get("dir") == "out" and m.get("type") == "result":
            seq.append("result")
    return seq


def cmd(args):
    c = args[0]
    if c == "rpc":
        m = rpc(args[1], json.loads(args[2]))
        print(json.dumps(m.get("result", m.get("error")), ensure_ascii=False))
        return 0 if "result" in m else 1
    if c == "info":
        print(json.dumps(info(args[1]), ensure_ascii=False))
    elif c == "launch":
        ls = launches(args[1])
        n = int(args[2]) if len(args) > 2 else -1
        print(json.dumps(launch_view(ls[n]) if ls else None, ensure_ascii=False))
    elif c == "launch_mode":
        # 마지막으로 띄운 프로세스가 처음 알린 권한 모드 (마지막 agent_launch 뒤 첫 session_state의 permissionMode)
        evs, mode = events(args[1]), None
        last = max((i for i, e in enumerate(evs) if e["kind"] == "agent_launch"), default=-1)
        for e in evs[last + 1:]:
            if e["kind"] == "session_state" and e["payload"].get("permissionMode"):
                mode = e["payload"]["permissionMode"]
                break
        print(json.dumps(mode))
    elif c == "launch_count":
        print(len(launches(args[1])))
    elif c == "state":
        print(json.dumps(state(args[1]), ensure_ascii=False))
    elif c == "kinds":
        print(json.dumps([e["kind"] for e in events(args[1])]))
    elif c == "payloads":
        print(json.dumps([e["payload"] for e in events(args[1]) if e["kind"] == args[2]], ensure_ascii=False))
    elif c == "api":
        i = info(args[1])
        agent = args[3] if len(args) > 3 else i.get("agentSessionId") or i["sessionId"]
        reqs = api_requests(agent)
        since = int(args[2]) if len(args) > 2 else 0
        print(json.dumps(reqs[since:]))
    elif c == "api_count":
        i = info(args[1])
        print(len(api_requests(i.get("agentSessionId") or i["sessionId"])))
    elif c == "raw_count":
        print(len(raw(args[1])))
    elif c == "controls":
        print(json.dumps(control_seq(args[1], args[3].split(","), int(args[2]))))
    elif c == "control_answers":
        # 그 subtype 제어 요청의 답(response 본문) 차례대로
        rows, asked, out = raw(args[1]), set(), []
        for r in rows:
            m = r.get("msg")
            if not isinstance(m, dict):
                continue
            if r.get("dir") == "in" and m.get("type") == "control_request" and m["request"].get("subtype") == args[2]:
                asked.add(m.get("request_id"))
            elif r.get("dir") == "out" and m.get("type") == "control_response" and (m.get("response") or {}).get("request_id") in asked:
                out.append(m["response"])
        print(json.dumps(out, ensure_ascii=False))
    elif c == "replays":
        # 그 세션의 claude가 낸 user 되돌림 줄 (isReplay)
        print(json.dumps([r["msg"] for r in raw(args[1]) if r.get("dir") == "out" and isinstance(r.get("msg"), dict) and r["msg"].get("type") == "user" and r["msg"].get("isReplay")], ensure_ascii=False))
    elif c == "out_types":
        # claude가 낸 줄의 type(·subtype) 차례 (since 줄부터)
        out = []
        for r in raw(args[1])[int(args[2]):]:
            m = r.get("msg")
            if r.get("dir") == "out" and isinstance(m, dict):
                out.append(m.get("type") + (":" + str(m.get("subtype")) if m.get("subtype") else ""))
        print(json.dumps(out))
    elif c == "pid_json":
        print(json.dumps(pid_json(args[1]), ensure_ascii=False))
    elif c == "transcript":
        print(transcript(args[1]) or "")
    elif c == "after_seen":
        # 세션 메타 agentRecordSeen(porchr가 마지막으로 본 기록 길이) 뒤에 Claude Code 기록에 붙은 줄의 type (permission-mode 줄은 그 모드도)
        i = info(args[1])
        meta = json.load(open(os.path.join(os.environ["PORCHR_STATE_DIR"], "sessions", i["sessionId"], "session.json"), encoding="utf-8"))
        path, out = transcript(i.get("agentSessionId") or i["sessionId"]), []
        if path:
            with open(path, "rb") as f:
                f.seek(meta.get("agentRecordSeen") or 0)
                for l in f.read().decode("utf-8", "replace").splitlines():
                    try:
                        d = json.loads(l)
                    except ValueError:
                        continue
                    out.append(str(d.get("type")) + (":" + str(d.get("permissionMode")) if d.get("type") == "permission-mode" else ""))
        print(json.dumps(out))
    elif c == "record_question":
        # Claude Code 대화 기록의 마지막 글 질문 user 줄의 permissionMode와 entrypoint (porchr는 entrypoint로 porchr 밖의 줄을 가른다)
        i = info(args[1])
        path, last = transcript(i.get("agentSessionId") or i["sessionId"]), None
        for l in open(path, encoding="utf-8") if path else []:
            if '"permissionMode"' not in l:
                continue
            d = json.loads(l)
            if d.get("type") == "user" and not d.get("isSidechain"):
                last = {"permissionMode": d.get("permissionMode"), "entrypoint": d.get("entrypoint")}
        print(json.dumps(last))
    elif c == "record_mode":
        # Claude Code 대화 기록의 마지막 모드 줄 (글 질문 user 줄의 permissionMode, permission-mode 줄): --resume이 이을 모드
        i = info(args[1])
        path, mode = transcript(i.get("agentSessionId") or i["sessionId"]), None
        for l in open(path, encoding="utf-8") if path else []:
            if '"permissionMode"' not in l:
                continue
            d = json.loads(l)
            if (d.get("type") == "user" and not d.get("isSidechain")) or d.get("type") == "permission-mode":
                mode = d.get("permissionMode", mode)
        print(json.dumps(mode))
    elif c == "meta":
        # 세션 메타 (session.json)
        print(open(os.path.join(os.environ["PORCHR_STATE_DIR"], "sessions", info(args[1])["sessionId"], "session.json"), encoding="utf-8").read())
    elif c == "pending_perms":
        # 답하지 않은 권한 요청: 요청 id와 도구 입력의 명령 (탭으로 나눔, 명령이 없으면 도구 이름)
        evs = events(args[1])
        done = {e["payload"]["requestId"] for e in evs if e["kind"] == "permission_resolved"}
        for e in evs:
            if e["kind"] == "permission_request" and e["payload"]["requestId"] not in done:
                tc = e["payload"].get("toolCall") or {}
                raw_in = tc.get("rawInput") or {}
                cmd = raw_in.get("command") if isinstance(raw_in, dict) else None
                print(e["payload"]["requestId"] + "\t" + " ".join(str(cmd or tc.get("title") or "?").split()))
    elif c == "keep_count":
        # 세션을 휴지통으로 보내기 전에 그 셈을 남긴다 (끝 셈은 목록의 세션만 읽는다)
        with open(REMOVED_COUNTS, "a", encoding="utf-8") as f:
            f.write(json.dumps(session_counts(args[1])) + "\n")
    elif c == "count":
        # 끝 셈: 시험 코어의 세션 전부 (원본·이벤트, 휴지통으로 보낸 것은 보내기 전에 남긴 셈)와 이 시험 폴더의 Claude Code 대화 기록
        rows = [session_counts(i["sessionId"]) for i in rpc("session.list", {})["result"]]
        if os.path.exists(REMOVED_COUNTS):
            rows += [json.loads(l) for l in open(REMOVED_COUNTS, encoding="utf-8") if l.strip()]
        procs, turns, titles = (sum(r[k] for r in rows) for k in ("processes", "turns", "titles"))
        reqs = {}
        for f in glob.glob(os.path.join(CLAUDE_HOME, "projects", args[1] + "*", "*.jsonl")):
            for l in open(f, encoding="utf-8"):
                if '"api-request"' in l:
                    d = json.loads(l)
                    if d.get("type") == "api-request":
                        k = (d.get("params") or {}).get("model")
                        reqs[k] = reqs.get(k, 0) + 1
        print(json.dumps({"processes": procs, "turns": turns, "titles": titles, "apiRequests": reqs}))
    else:
        raise SystemExit(f"모르는 명령: {c}")
    return 0


sys.exit(cmd(sys.argv[1:]))
PY
export PORCHR_BIN_PATH="$BIN"

SETTINGS_BEFORE="$(settings_sum)"
CLAUDE_VERSION="$("$CLAUDE_BIN" --version 2>/dev/null | head -1)"
RAW_PROCS=$((RAW_PROCS + 1))
echo "임시 폴더: $TMP"
echo "claude: $CLAUDE_BIN ($CLAUDE_VERSION)"
echo "porchr: $BIN ($("$BIN" --version))"

# ── spec ─────────────────────────────────────────────────────────────────────────────────────────────────────────────
scene_spec() {
  local D S L A R ST OUT n code
  D="$(scene_dir spec)"
  S="$("$BIN" new --cwd "$D" --permission-mode manual)" || { bad "porchr new"; return; }
  OUT="$(ask "$S" "Reply with exactly one word: apple")"
  answer_is "$OUT" apple || bad "첫 턴의 답: $OUT"
  L="$(rc launch "$S")"
  expect "띄울 때 --model haiku --effort low (출처 config)" 'j["groups"].get("model") == [["--model", "haiku"], "config"] and j["groups"].get("effort") == [["--effort", "low"], "config"]' "$L"
  ST="$(rc state "$S")"
  expect "띄운 뒤 알린 값 (get_settings applied, init): 모델 claude-haiku-*, effort low" 'j.get("model", "").startswith("claude-haiku") and (j.get("effort") or {}).get("level") == "low"' "$ST"
  expect "spec과 알린 값이 다르지 않다" 'not j["spec"].get("modelDiffers") and not j["spec"].get("effortDiffers")' "$(rc info "$S")"
  A="$(rc api "$S")"
  expect "API에 간 값: claude-haiku-* · low" 'len(j) >= 1 and all(m.startswith("claude-haiku") and e == "low" for m, e, _ in j)' "$A"
  expect "initialize 답의 모델 목록 (available_models): 모델마다 value·effortLevels" 'len(j) == 1 and any(m.get("effortLevels") for m in j[0]["models"]) and all("value" in m for m in j[0]["models"])' "$(rc payloads "$S" available_models)"

  # 쉬면 바로: set_model → apply_flag_settings → get_settings, 알린 값
  n="$(rc raw_count "$S")"
  R="$("$BIN" spec "$S" --model sonnet --effort medium --json)" || bad "쉬는 세션 porchr spec: $R"
  expect "쉬면 바로 보내고 알린 값: claude-sonnet-* · medium" 'j["delivery"] == "now" and j["reported"]["model"].startswith("claude-sonnet") and j["reported"]["effort"] == "medium"' "$R"
  expect "set_model → apply_flag_settings → 두 답 → get_settings" 'j[:2] == ["set_model=sonnet", "apply_flag_settings=medium"] and set(j[2:4]) == {"<set_model:success>", "<apply_flag_settings:success>"} and j[4:6] == ["get_settings", "<get_settings:success>"]' "$(rc controls "$S" "$n" set_model,apply_flag_settings,get_settings)"
  expect "첫 턴 뒤 set_model은 /model 기록 줄(isReplay, local_command_run)을 낸다: porchr는 그대로 보인다 (agent_output cli_text)" \
    'any(o.get("kind") == "cli_text" and ((o.get("raw") or {}).get("local_command_run") or {}).get("command") == "model" and "Set model to" in (o.get("text") or "") for o in j)' "$(rc payloads "$S" agent_output)"
  n="$(rc api_count "$S")"
  OUT="$(ask "$S" "Reply with exactly one word: banana")"
  answer_is "$OUT" banana || bad "바꾼 뒤 턴의 답: $OUT"
  expect "바꾼 뒤 턴이 API에 보낸 값: claude-sonnet-* · medium" 'len(j) >= 1 and all(m.startswith("claude-sonnet") and e == "medium" for m, e, _ in j)' "$(rc api "$S" "$n")"

  # 턴 중에 바꾸면 그 턴 끝에, 다음 질문보다 먼저
  n="$(rc api_count "$S")"
  local nraw; nraw="$(rc raw_count "$S")"
  timeout 180 "$BIN" prompt "$S" "Write the whole numbers from 1 to 150, one per line, and nothing else." --wait > "$TMP/spec-turn.txt" 2>&1 &
  local PW=$!
  wait_for 50 '[ "$(rc state "$S" | python3 -I -c "import json,sys; print(json.load(sys.stdin).get(\"state\"))")" = running ]' || note "턴이 도는 것을 보지 못했다"
  R="$("$BIN" spec "$S" --model haiku --effort low --json)" || bad "턴 중 porchr spec: $R"
  expect "턴이 도는 중이면 turn_end (spec.pending)" 'j["delivery"] == "turn_end" and j["spec"].get("pending") and "reported" not in j' "$R"
  wait "$PW" || bad "숫자 턴: $(tail -3 "$TMP/spec-turn.txt")"
  wait_for 75 '[ "$(rc info "$S" | python3 -I -c "import json,sys; print(bool(json.load(sys.stdin)[\"spec\"].get(\"pending\")))")" = False ]' || bad "턴 끝에 보낸 뒤 pending이 풀린다"
  expect "턴이 도는 동안 API에 간 값은 앞 spec 그대로: claude-sonnet-* · medium" 'len(j) >= 1 and all(m.startswith("claude-sonnet") and e == "medium" for m, e, _ in j)' "$(rc api "$S" "$n")"
  expect "턴 끝(result) 뒤에 set_model → apply_flag_settings → get_settings" \
    'j.index("result") < j.index("set_model=haiku") and "apply_flag_settings=low" in j and j.index("set_model=haiku") < j.index("get_settings")' "$(rc controls "$S" "$nraw" set_model,apply_flag_settings,get_settings)"
  expect "턴 끝에 보낸 값을 받아들였다 (agent_spec applied, 알린 값 claude-haiku-* · low)" \
    'j[-1]["phase"] == "applied" and j[-1]["reported"]["model"].startswith("claude-haiku") and j[-1]["reported"].get("effort") == "low"' "$(rc payloads "$S" agent_spec)"
  n="$(rc api_count "$S")"
  OUT="$(ask "$S" "Reply with exactly one word: cherry")"
  answer_is "$OUT" cherry || bad "턴 끝에 바꾼 뒤 턴의 답: $OUT"
  expect "다음 턴이 API에 보낸 값: claude-haiku-* · low" 'len(j) >= 1 and all(m.startswith("claude-haiku") and e == "low" for m, e, _ in j)' "$(rc api "$S" "$n")"

  # 거절·막기
  code=0; "$BIN" spec "$S" --model porchr-no-such-model > /dev/null 2> "$TMP/spec.err" || code=$?
  [ "$code" = 1 ] && grep -q "not found" "$TMP/spec.err" && ok "모르는 모델은 Claude Code가 거절한다 (not_found, 글 그대로): $(cat "$TMP/spec.err")" || bad "모르는 모델 거절: $code $(cat "$TMP/spec.err")"
  expect "거절하면 spec은 앞 값 (haiku)" 'j["spec"]["model"] == "haiku"' "$(rc info "$S")"
  expect "set_model 오류 답의 모양: error_code not_found, model은 지금 모델" \
    'j[-1]["subtype"] == "error" and j[-1].get("error_code") == "not_found" and j[-1].get("model", "").startswith("claude-haiku")' "$(rc control_answers "$S" set_model)"
  n="$(rc raw_count "$S")"
  code=0; "$BIN" spec "$S" --effort turbo > /dev/null 2> "$TMP/spec.err" || code=$?
  [ "$code" = 1 ] && ok "모르는 effort는 porchr가 막는다 (Claude Code는 받고 버린다)" || bad "모르는 effort: $code $(cat "$TMP/spec.err")"
  expect "막은 effort는 보내지 않는다" 'j == []' "$(rc controls "$S" "$n" apply_flag_settings)"

  # 이어 띄울 때 spec
  "$BIN" close "$S"
  n="$(rc api_count "$S")"
  OUT="$(ask "$S" "Reply with exactly one word: date")"
  answer_is "$OUT" date || bad "이어 띄운 턴의 답: $OUT"
  L="$(rc launch "$S")"
  expect "이어 띄울 때 --resume과 spec (--model haiku --effort low, 출처 session)" \
    'j["resume"] and j["groups"].get("model") == [["--model", "haiku"], "session"] and j["groups"].get("effort") == [["--effort", "low"], "session"]' "$L"
  expect "이어 띄운 턴이 API에 보낸 값: claude-haiku-* · low" 'len(j) >= 1 and all(m.startswith("claude-haiku") and e == "low" for m, e, _ in j)' "$(rc api "$S" "$n")"
}

# ── mode ─────────────────────────────────────────────────────────────────────────────────────────────────────────────
scene_mode() {
  local D A B C E M OUT L code
  D="$(scene_dir mode)"; mkdir -p "$D/a" "$D/b" "$D/c" "$D/e"
  # 다음 모드 차례 (질문 없이: 프로세스만 띄운다)
  A="$("$BIN" new --cwd "$D/a" --permission-mode manual)" || { bad "porchr new"; return; }
  M="$("$BIN" mode "$A" 2> "$TMP/mode.err")" && [ "$M" = acceptEdits ] && ok "manual의 다음 모드: acceptEdits" || bad "manual의 다음 모드: $M $(cat "$TMP/mode.err")"
  M="$("$BIN" mode "$A" plan 2> "$TMP/mode.err")" && [ "$M" = plan ] && ok "모드를 주면 그 모드 (plan)" || bad "porchr mode plan: $M $(cat "$TMP/mode.err")"
  code=0; M="$("$BIN" mode "$A" 2> "$TMP/mode.err")" || code=$?
  # 다음은 auto: bypass는 차례에 없어 보내지 않는다 (계정에서 auto가 꺼졌으면 Claude Code가 거절해 건너뛰고 default = manual)
  if [ "$code" = 0 ] && ! grep -q "bypassPermissions" "$TMP/mode.err" && { [ "$M" = auto ] || { [ "$M" = manual ] && grep -q "^skipped auto\|^건너뜀 auto" "$TMP/mode.err"; }; }; then
    ok "다음 모드는 bypassPermissions를 보내지 않고 건너뛴다 → $M"
  else
    bad "plan 다음에 bypassPermissions를 보내지 않고 auto(꺼진 계정이면 manual)여야 한다: $code $M $(cat "$TMP/mode.err")"
  fi
  expect "늘 --allow-dangerously-skip-permissions로 띄운다 (manual로 정한 세션도)" 'j["groups"].get("allow_bypass", [None])[0] == ["--allow-dangerously-skip-permissions"]' "$(rc launch "$A")"
  M="$("$BIN" mode "$A" bypassPermissions 2> "$TMP/mode.err")" && [ "$M" = bypassPermissions ] && ok "이름을 주면 manual로 정한 세션도 bypassPermissions로 바꿀 수 있다" || bad "manual 세션에서 이름으로 bypass: $M $(cat "$TMP/mode.err")"
  code=0; "$BIN" mode "$A" porchr-no-such-mode > /dev/null 2> "$TMP/mode.err" || code=$?
  [ "$code" = 1 ] && [ -s "$TMP/mode.err" ] && ok "모르는 모드는 CLI가 거절한다: $(cat "$TMP/mode.err")" || bad "모르는 모드: $code $(cat "$TMP/mode.err")"
  OUT="$("$BIN" mode "$A" manual --json 2>&1)"
  expect "manual이라는 이름을 Claude Code가 받는다 (답은 default)" 'j["mode"] == "default"' "$OUT"
  expect "모드를 주면 agent_spec이 남는다 (plan, bypassPermissions, manual)" '[p["spec"].get("permissionMode") for p in j if p["phase"] == "applied"] == ["plan", "bypassPermissions", "manual"]' "$(rc payloads "$A" agent_spec)"

  # 정한 모드가 없는 세션: porchr는 --permission-mode를 넘기지 않는다. 세션 안에서 바꾼 모드는 이어 띄울 때 porchr가 넘긴다: Claude Code -p는
  # 대화 기록에서 plan만 잇는다 (plan으로 턴이 돌았으면 넘기지 않는다)
  B="$("$BIN" new --cwd "$D/b")"
  OUT="$(ask "$B" "Reply with exactly one word: kiwi")"
  answer_is "$OUT" kiwi || bad "정한 모드 없는 세션의 첫 턴: $OUT"
  expect "정한 모드가 없으면 --permission-mode를 넘기지 않는다" '"permission_mode" not in j["groups"]' "$(rc launch "$B")"
  note "정한 모드가 없을 때 Claude Code가 알린 모드: $(rc state "$B" | python3 -I -c 'import json,sys; print(json.load(sys.stdin).get("permissionMode"))')"
  # 모드를 plan으로 바꾼 뒤 그 모드로 턴이 돌았으면: Claude Code는 대화 기록의 user 줄마다 permissionMode를 적고 --resume에서 plan은 잇는다
  M="$("$BIN" mode "$B" plan 2>&1)"; [ "$M" = plan ] || bad "porchr mode plan: $M"
  OUT="$(ask "$B" "Reply with exactly one word: lemon")"
  answer_is "$OUT" lemon || bad "plan 턴: $OUT"
  "$BIN" close "$B"
  OUT="$(ask "$B" "Reply with exactly one word: lime")"
  answer_is "$OUT" lime || bad "이어 띄운 턴: $OUT"
  L="$(rc launch "$B")"
  expect "plan으로 턴이 돌았으면 이어 띄워도 --permission-mode를 넘기지 않는다 (기록이 plan을 잇는다)" 'j["resume"] and "permission_mode" not in j["groups"]' "$L"
  expect "바꾼 모드(plan)로 턴이 돌았으면 Claude Code가 --resume에서 그 모드를 잇는다" 'j.get("permissionMode") == "plan"' "$(rc state "$B")"
  # 모드를 바꾸고 턴 없이 닫으면: 바꾼 모드는 기록에 남지 않는다 (--resume만으로는 기록의 마지막 user 줄 모드 plan으로 뜬다). porchr는 CLI가
  # 마지막으로 알린 모드가 기록에서 이어질 모드와 다르니 그 모드를 넘긴다 (출처 agent, porchr#42)
  M="$("$BIN" mode "$B" acceptEdits 2>&1)"; [ "$M" = acceptEdits ] || bad "porchr mode acceptEdits: $M"
  "$BIN" close "$B"
  expect "턴 없이 바꾼 모드는 Claude Code 기록에 남지 않는다 (기록의 마지막 모드 줄은 plan)" 'j == "plan"' "$(rc record_mode "$B")"
  "$BIN" mode "$B" acceptEdits > /dev/null 2>&1 || true   # 질문 없이 띄우기만 한다 (뜬 모드가 이미 acceptEdits면 바꿀 것이 없다)
  expect "턴 없이 바꾼 모드로 이어 띄운다: --resume과 --permission-mode acceptEdits (출처 agent)" \
    'j["resume"] and j["groups"].get("permission_mode") == [["--permission-mode", "acceptEdits"], "agent"]' "$(rc launch "$B")"
  expect "그 프로세스는 acceptEdits로 뜬다" 'j == "acceptEdits"' "$(rc launch_mode "$B")"
  expect "넘긴 모드를 세션에 정한 모드로 남기지 않는다" 'j.get("permissionMode") is None' "$(rc meta "$B")"
  # acceptEdits·manual로 턴이 돌았어도: Claude Code -p는 기록에서 plan만 잇고 다른 모드는 자기 설정 모드로 뜬다 (2.1.335). porchr가 넘긴다
  OUT="$(ask "$B" "Reply with exactly one word: pear")"
  answer_is "$OUT" pear || bad "acceptEdits 턴: $OUT"
  "$BIN" close "$B"
  expect "acceptEdits로 턴이 돌았으면 기록의 마지막 모드 줄은 acceptEdits" 'j == "acceptEdits"' "$(rc record_mode "$B")"
  OUT="$(ask "$B" "Reply with exactly one word: plum")"
  answer_is "$OUT" plum || bad "acceptEdits 뒤 이어 띄운 턴: $OUT"
  expect "acceptEdits로 턴이 돌았어도 이어 띄울 때 --permission-mode acceptEdits (출처 agent)" \
    'j["resume"] and j["groups"].get("permission_mode") == [["--permission-mode", "acceptEdits"], "agent"]' "$(rc launch "$B")"
  expect "그 프로세스는 acceptEdits로 뜬다" 'j.get("permissionMode") == "acceptEdits"' "$(rc state "$B")"
  M="$("$BIN" mode "$B" manual 2>&1)"; [ "$M" = manual ] || bad "porchr mode manual: $M"
  OUT="$(ask "$B" "Reply with exactly one word: grape")"
  answer_is "$OUT" grape || bad "manual 턴: $OUT"
  "$BIN" close "$B"
  OUT="$(ask "$B" "Reply with exactly one word: fig")"
  answer_is "$OUT" fig || bad "manual 뒤 이어 띄운 턴: $OUT"
  expect "manual로 턴이 돌았어도 이어 띄울 때 --permission-mode manual (출처 agent): 말없이 Claude 설정 모드가 되지 않는다" \
    'j["resume"] and j["groups"].get("permission_mode") == [["--permission-mode", "manual"], "agent"]' "$(rc launch "$B")"
  expect "그 프로세스는 default(manual)로 뜬다" 'j.get("permissionMode") == "default"' "$(rc state "$B")"
  expect "모드를 바꾼 적이 있다고 세션 메타에 남는다 (agentPermissionChanged)" 'j.get("agentPermissionChanged") is True and j.get("permissionMode") is None' "$(rc meta "$B")"

  # bypass로 정한 세션을 바꾼 모드로 이어 띄워도 --allow-dangerously-skip-permissions (늘): bypass로 다시 바꿀 수 있다
  C="$("$BIN" new --cwd "$D/c" --permission-mode bypassPermissions)"
  OUT="$(ask "$C" "Reply with exactly one word: mango")"
  answer_is "$OUT" mango || bad "bypass 세션의 첫 턴: $OUT"
  expect "bypass로 정한 세션은 --permission-mode bypassPermissions로 띄운다" 'j["groups"].get("permission_mode", [None])[0] == ["--permission-mode", "bypassPermissions"]' "$(rc launch "$C")"
  M="$("$BIN" mode "$C" plan 2>&1)"; [ "$M" = plan ] || bad "bypass 세션 porchr mode plan: $M"
  "$BIN" close "$C"
  OUT="$(ask "$C" "Reply with exactly one word: melon")"
  answer_is "$OUT" melon || bad "bypass 세션 이어 띄운 턴: $OUT"
  expect "바꾼 모드(plan, 출처 agent)와 --allow-dangerously-skip-permissions로 이어 띄운다" \
    'j["resume"] and j["groups"].get("permission_mode") == [["--permission-mode", "plan"], "agent"] and j["groups"].get("allow_bypass", [None])[0] == ["--allow-dangerously-skip-permissions"]' "$(rc launch "$C")"
  expect "그 프로세스는 plan으로 뜬다" 'j.get("permissionMode") == "plan"' "$(rc state "$C")"
  M="$("$BIN" mode "$C" bypassPermissions 2> "$TMP/mode.err")" && [ "$M" = bypassPermissions ] && ok "--allow-dangerously-skip-permissions로 띄운 프로세스는 bypassPermissions로 바꿀 수 있다" || bad "bypass로 되돌리기: $M $(cat "$TMP/mode.err")"

  # 정한 모드가 있는 세션도 닫은 사이 porchr 밖(터미널)에서 바꾼 모드로 이어 띄운다 (그 대화에서 마지막으로 고른 모드, 정한 모드는 그대로).
  # porchr는 기록 줄의 entrypoint로 밖의 줄을 가른다 (porchr의 claude -p는 sdk-cli, 터미널은 cli: 2026-12-10 터미널 claude로 봤다).
  # 터미널 대신 porchr 밖의 claude -p로 같은 대화를 이어 질문한다. 그런데 -p는 CLAUDE_CODE_ENTRYPOINT=cli를 sdk-cli로 바꿔 적어서
  # (porchr가 [claude] pass_env로 cli를 넘겨도 제 줄을 sdk-cli로 보는 까닭) 밖의 줄은 porchr가 쓰지 않는 다른 이름으로 쓴다
  E="$("$BIN" new --cwd "$D/e" --permission-mode manual)"
  OUT="$(ask "$E" "Reply with exactly one word: cherry")"
  answer_is "$OUT" cherry || bad "manual로 정한 세션의 첫 턴: $OUT"
  "$BIN" close "$E"
  local AE; AE="$(rc info "$E" | python3 -I -c 'import json,sys; j=json.load(sys.stdin); print(j.get("agentSessionId") or j["sessionId"])')"
  outside_p() {  # <entrypoint> <모드> <낱말>: porchr 밖의 claude -p로 그 대화를 이어 질문한다
    OUT="$(cd "$D/e" && CLAUDE_CODE_ENTRYPOINT="$1" timeout 180 "$CLAUDE_BIN" -p "Reply with exactly one word: $3" --resume "$AE" --permission-mode "$2" --model haiku --effort low --output-format json < /dev/null 2>&1)"
    RAW_PROCS=$((RAW_PROCS + 1)); RAW_TURNS=$((RAW_TURNS + 1))
    grep -qi "$3" <<<"$OUT" || bad "porchr 밖 claude -p --resume ($1): $(cut -c1-300 <<<"$OUT")"
  }
  outside_p cli plan apple
  expect "CLAUDE_CODE_ENTRYPOINT=cli로 띄운 claude -p의 질문 줄은 entrypoint sdk-cli (porchr 제 줄과 같은 이름)" 'j == {"permissionMode": "plan", "entrypoint": "sdk-cli"}' "$(rc record_question "$E")"
  outside_p porchr-real-outside acceptEdits lemon
  expect "다른 이름으로 띄운 claude -p의 질문 줄: acceptEdits, entrypoint porchr-real-outside" 'j == {"permissionMode": "acceptEdits", "entrypoint": "porchr-real-outside"}' "$(rc record_question "$E")"
  OUT="$(ask "$E" "Reply with exactly one word: peach")"  # 밖의 마지막 질문 줄이 acceptEdits다 (그 앞 sdk-cli 줄은 porchr 제 것으로 본다)
  answer_is "$OUT" peach || bad "밖에서 이은 뒤 porchr에서 이어 띄운 턴: $OUT"
  expect "정한 모드(manual)가 있어도 밖에서 바꾼 모드로 이어 띄운다: --resume과 --permission-mode acceptEdits (출처 agent)" \
    'j["resume"] and j["groups"].get("permission_mode") == [["--permission-mode", "acceptEdits"], "agent"]' "$(rc launch "$E")"
  expect "그 프로세스는 acceptEdits로 뜬다" 'j.get("permissionMode") == "acceptEdits"' "$(rc state "$E")"
  expect "정한 모드는 세션에 그대로 (manual, session)" 'j.get("permissionMode") == "manual" and j.get("permissionOrigin") == "session"' "$(rc meta "$E")"
  note "porchr의 턴 뒤 기록의 마지막 모드 줄: $(rc record_mode "$E")"
  # porchr에서 정한 모드로 되돌리면 정한 모드로 이어 띄운다: 그 사이 porchr의 claude가 턴마다 다시 붙인 옛 줄은 밖에서 바꾼 것으로 보지 않는다
  M="$("$BIN" mode "$E" manual 2>&1)"; [ "$M" = manual ] || bad "porchr mode manual: $M"
  "$BIN" close "$E"
  "$BIN" mode "$E" manual > /dev/null 2>&1 || true   # 질문 없이 띄우기만 한다
  expect "porchr에서 정한 모드로 되돌린 뒤 이어 띄우면 --permission-mode manual (출처 session)" \
    'j["resume"] and j["groups"].get("permission_mode") == [["--permission-mode", "manual"], "session"]' "$(rc launch "$E")"
  expect "그 프로세스는 default(manual)로 뜬다" 'j == "default"' "$(rc launch_mode "$E")"
  # 터미널에서 Shift+Tab만 누르고 끝낸 것처럼 기록에 permission-mode 줄(acceptEdits)을 넣는다. 그 뒤 그 대화를 이은 claude는 (-p도) 그 줄을
  # 옛 값 그대로 다시 붙인다: 턴 안에서 붙이면 porchr가 턴 끝에 적는 본 길이 앞이다. 끝날 때 붙이면 그 뒤라 porchr는 밖에서 바꾼 모드로 본다
  "$BIN" close "$E"
  python3 -I -c 'import json,sys; open(sys.argv[1],"a").write(json.dumps({"type":"permission-mode","permissionMode":"acceptEdits","sessionId":sys.argv[2]})+"\n")' "$(rc transcript "$AE")" "$AE"
  OUT="$(ask "$E" "Reply with exactly one word: olive")"
  answer_is "$OUT" olive || bad "모드 줄을 넣은 뒤 porchr에서 이어 띄운 턴: $OUT"
  expect "밖의 permission-mode 줄(acceptEdits)로 이어 띄운다 (출처 agent)" \
    'j["resume"] and j["groups"].get("permission_mode") == [["--permission-mode", "acceptEdits"], "agent"]' "$(rc launch "$E")"
  M="$("$BIN" mode "$E" plan 2>&1)"; [ "$M" = plan ] || bad "porchr mode plan: $M"
  OUT="$(ask "$E" "Reply with exactly one word: melon")"
  answer_is "$OUT" melon || bad "plan 턴: $OUT"
  note "porchr가 본 길이 뒤 (plan 턴 끝, 닫기 전): $(rc after_seen "$E")"
  "$BIN" close "$E"
  note "porchr가 본 길이 뒤 (닫은 뒤): $(rc after_seen "$E")"
  "$BIN" mode "$E" plan > /dev/null 2>&1 || true   # 질문 없이 띄우기만 한다
  expect "porchr에서 바꾼 plan으로 이어 띄운다: porchr의 claude가 다시 붙인 옛 acceptEdits 줄은 밖에서 바꾼 것이 아니다" \
    'j["resume"] and j["groups"].get("permission_mode") == [["--permission-mode", "plan"], "agent"]' "$(rc launch "$E")"
}

# ── title ────────────────────────────────────────────────────────────────────────────────────────────────────────────
scene_title() {
  local D S OUT I PJ NAME
  D="$(scene_dir title)"
  S="$("$BIN" new --cwd "$D" --permission-mode manual)" || { bad "porchr new"; return; }
  ask "$S" "Reply with exactly one word: one" > /dev/null
  ask "$S" "In one short sentence, explain why the sky looks blue during the day." > /dev/null
  wait_for 50 '[ "$(rc control_answers "$S" generate_session_title | python3 -I -c "import json,sys; j=json.load(sys.stdin); print(any(isinstance((a.get(\"response\") or {}).get(\"title\"), str) for a in j))")" = True ]' || true
  local ANS; ANS="$(rc control_answers "$S" generate_session_title)"
  expect "generate_session_title 답의 모양: success와 title (글이나 null)" 'len(j) >= 1 and all(a["subtype"] == "success" and "title" in (a.get("response") or {}) and (a["response"]["title"] is None or isinstance(a["response"]["title"], str)) for a in j)' "$ANS"
  note "제목 답 차례: $(python3 -I -c 'import json,sys; print([a["response"]["title"] for a in json.loads(sys.argv[1]) if a["subtype"] == "success"])' "$ANS" 2>/dev/null)"
  I="$(rc info "$S")"
  expect "받은 제목이 세션 이름 (출처 agent)" 'j.get("titleSource") == "agent" and j.get("title")' "$I"
  local AGENT; AGENT="$(python3 -I -c 'import json,sys; j=json.loads(sys.argv[1]); print(j.get("agentSessionId") or j["sessionId"])' "$I")"
  PJ="$(rc pid_json "$AGENT")"
  expect "~/.claude/sessions/<pid>.json: 그 대화의 살아 있는 claude (pid·sessionId·procStart·kind·entrypoint)" 'j and all(k in j for k in ("pid", "sessionId", "procStart", "kind", "entrypoint"))' "$PJ"
  note "pid 파일: kind=$(python3 -I -c 'import json,sys; j=json.loads(sys.argv[1]) or {}; print(j.get("kind"), "entrypoint=" + str(j.get("entrypoint")), "name=" + str(j.get("name")), "nameSource=" + str(j.get("nameSource")))' "$PJ")"
  NAME="porchr-real-$(date +%s)"
  "$BIN" rename "$S" "$NAME" > /dev/null || bad "porchr rename"
  wait_for 50 '[ "$(rc pid_json "$AGENT" | python3 -I -c "import json,sys; print((json.load(sys.stdin) or {}).get(\"name\"))")" = "$NAME" ]' \
    && ok "rename_session이 sessions/<pid>.json의 name에 남는다" || bad "rename_session 뒤 pid 파일 name: $(rc pid_json "$AGENT")"
  local T; T="$(rc transcript "$AGENT")"
  [ -n "$T" ] && grep -q "\"custom-title\"" "$T" && grep -qF "$NAME" "$T" && ok "rename_session이 대화 기록에 custom-title로 남는다" || bad "대화 기록의 custom-title: $T"
  expect "rename_session 답은 success" 'j and j[-1]["subtype"] == "success"' "$(rc control_answers "$S" rename_session)"
}

# ── files ────────────────────────────────────────────────────────────────────────────────────────────────────────────
# 후보 (session.file_suggestions): JSON
suggest() { rc rpc session.file_suggestions "$(python3 -I -c 'import json,sys; print(json.dumps({"sessionId": sys.argv[1], "query": sys.argv[2]}))' "$1" "$2")"; }
# 셸 폴더를 물은 file_suggestions의 마지막 답의 cwd (코어는 빈 글로 묻는다)
cli_cwd() { rc control_answers "$1" file_suggestions | python3 -I -c 'import json,sys; j=json.load(sys.stdin); print((j[-1].get("response") or {}).get("cwd", "") if j else "")'; }
# 도는 턴(pid $1)이 끝날 때까지 세션 $2의 권한 요청: 명령이 정규식 $3에 맞으면 허락, 아니면 거절하고 bad (모델이 다른 명령·도구를 청할 수 있다)
perms_while() {
  local PW="$1" S="$2" RE="$3" RID CMD DENIED=""
  while kill -0 "$PW" 2>/dev/null; do
    while IFS=$'\t' read -r RID CMD; do
      [ -n "$RID" ] || continue
      [[ " $DENIED " == *" $RID "* ]] && continue   # 한 번 거절한 요청은 다시 보지 않는다
      if [ -n "$RE" ] && [[ "$CMD" =~ $RE ]]; then
        "$BIN" allow "$S" --request "$RID" > /dev/null 2>&1
      else
        "$BIN" deny "$S" --request "$RID" > /dev/null 2>&1
        DENIED="$DENIED $RID"
        bad "청하지 않은 권한 요청을 거절했다: $CMD"
      fi
    done < <(rc pending_perms "$S")
    sleep 0.5
  done
}
# 후보는 코어가 세션 폴더를 기준으로 만든다. 코어가 기대는 Claude Code 동작 둘: 빈 글 file_suggestions 답의 cwd가 에이전트 셸의 지금 폴더다
# (cd를 따라간다: 넣을 글을 상대·절대로 고르는 근거), 작업 폴더 밖 절대 경로의 @도 펼친다 (밖의 후보는 절대 경로로 넣는다)
scene_files() {
  local D O S R PW A T0 T1
  D="$(scene_dir files)"; D="$(python3 -I -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$D")"
  O="$(scene_dir files-out)"; O="$(python3 -I -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$O")"
  mkdir -p "$D/sub"; echo a > "$D/alpha.txt"; echo "BETA-WORD-7" > "$D/sub/beta.txt"; echo "OUTSIDE-WORD-9" > "$O/secret.txt"
  S="$("$BIN" new --cwd "$D" --permission-mode manual)" || { bad "porchr new"; return; }
  R="$(suggest "$S" "")"
  expect "띄우기 전: 코어가 세션 폴더에서 (source folder), 기준(cwd)은 세션 폴더, 상대 경로" "j['source'] == 'folder' and j.get('cwd') == '$D' and {'path': 'alpha.txt'} in j['suggestions']" "$R"
  "$BIN" mode "$S" manual > /dev/null 2>&1   # 질문 없이 띄운다
  wait_for 50 'suggest "$S" "" > /dev/null; [ "$(cli_cwd "$S")" = "$D" ]' \
    && ok "띄운 뒤: 빈 글 file_suggestions 답의 cwd = 세션 폴더" || bad "띄운 뒤 빈 글 답의 cwd: $(rc control_answers "$S" file_suggestions | cut -c1-300)"
  R="$(suggest "$S" "alp")"
  expect "셸이 세션 폴더면 상대 경로, 후보는 코어의 것 (source folder)" "j['source'] == 'folder' and j['suggestions'] == [{'path': 'alpha.txt'}] and j.get('cwd') == '$D'" "$R"
  # 에이전트 셸이 cd하면 (cd sub만 허락한다)
  timeout 180 "$BIN" prompt "$S" "Use the Bash tool to run exactly this command and nothing else: cd sub" --wait > "$TMP/files-turn.txt" 2>&1 &
  PW=$!
  perms_while "$PW" "$S" '^cd (\./)?sub/?$'
  wait "$PW" || bad "cd 턴: $(tail -3 "$TMP/files-turn.txt")"
  grep -v '^> ' "$TMP/files-turn.txt" | grep -c "Bash" > /dev/null || note "cd 턴에 Bash 도구가 보이지 않는다: $(tail -5 "$TMP/files-turn.txt")"
  wait_for 25 'suggest "$S" "" > /dev/null; [ "$(cli_cwd "$S")" = "$D/sub" ]' \
    && ok "cd 뒤: 빈 글 답의 cwd = cd한 폴더 (Claude Code가 셸의 지금 폴더를 싣는다)" || bad "cd 뒤 빈 글 답의 cwd: $(rc control_answers "$S" file_suggestions | cut -c1-300)"
  R="$(suggest "$S" "bet")"
  expect "셸이 다른 폴더면 세션 폴더 안 후보도 절대 경로, 보일 글(label)은 세션 폴더 기준" "j['suggestions'] == [{'path': '$D/sub/beta.txt', 'label': 'sub/beta.txt'}] and j.get('cwd') == '$D/sub'" "$R"
  R="$(suggest "$S" "../files-o")"
  expect "../는 세션 폴더의 부모를 한 단계, 절대 경로" "j['suggestions'] == [{'path': '$O/', 'label': '../files-out/'}]" "$R"
  # 넣은 절대 경로를 claude가 펼친다: 셸이 다른 폴더일 때 세션 폴더 안 파일과 작업 폴더 밖 파일 (도구 없이)
  T0="$(rc payloads "$S" tool_call | python3 -I -c 'import json,sys; print(len(json.load(sys.stdin)))')"
  ask "$S" "Reply with only the two words written in @$D/sub/beta.txt and @$O/secret.txt, separated by one space. Do not use any tools." > "$TMP/files-ask.txt" &
  PW=$!
  perms_while "$PW" "$S" ""
  wait "$PW"
  A="$(cat "$TMP/files-ask.txt")"
  [[ "$A" == *BETA-WORD-7* && "$A" == *OUTSIDE-WORD-9* ]] && ok "절대 경로 @ 둘을 claude가 펼쳤다 (세션 폴더 안·작업 폴더 밖)" || bad "절대 경로 @ 펼치기: $A"
  T1="$(rc payloads "$S" tool_call | python3 -I -c 'import json,sys; print(len(json.load(sys.stdin)))')"
  [ "$T0" = "$T1" ] && ok "펼치기는 도구 없이 (claude가 글에 붙였다)" || note "그 턴에 도구 호출 $((T1 - T0))개: 모델이 파일을 다시 읽었을 수 있다"
}

# ── history ──────────────────────────────────────────────────────────────────────────────────────────────────────────
scene_history() {
  local D ID OUT L FK AD F2 code
  D="$(scene_dir history)"; D="$(python3 -I -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$D")"
  ID="$(uuidgen | tr 'A-Z' 'a-z')"
  OUT="$(cd "$D" && timeout 180 "$CLAUDE_BIN" -p "Reply with exactly one word: outside" --model haiku --effort low --session-id "$ID" --output-format json < /dev/null 2>&1)"
  RAW_PROCS=$((RAW_PROCS + 1)); RAW_TURNS=$((RAW_TURNS + 1))
  grep -qi outside <<<"$OUT" || { bad "porchr 밖 claude -p: $(cut -c1-300 <<<"$OUT")"; return; }
  OUT="$(cd "$D" && "$BIN" agent-sessions --json)"
  expect "porchr agent-sessions: porchr 밖 대화가 그 폴더 목록에 (첫 글)" "any(s[\"agentSessionId\"] == \"$ID\" and \"outside\" in (s.get(\"firstPrompt\") or \"\") for s in j[\"sessions\"])" "$OUT"
  # 다른 곳에서 열림: 질문 없이 떠 있는 claude -p --resume
  mkfifo "$TMP/hold.in"
  (cd "$D" && exec "$CLAUDE_BIN" -p --input-format stream-json --output-format stream-json --verbose --resume "$ID" --model haiku < "$TMP/hold.in" > "$TMP/hold.out" 2> "$TMP/hold.err") &
  HOLD_PID=$!
  exec 7> "$TMP/hold.in"
  RAW_PROCS=$((RAW_PROCS + 1))
  wait_for 75 '[ "$(rc pid_json "$ID")" != null ]' && ok "질문 없이 떠 있는 claude -p --resume도 sessions/<pid>.json을 쓴다" || bad "떠 있는 claude의 pid 파일이 없다"
  code=0; "$BIN" new --agent-session "$ID" > /dev/null 2> "$TMP/hist.err" || code=$?
  [ "$code" = 4 ] && ok "다른 곳에서 열린 대화는 잇지 않는다 (종료 코드 4)" || bad "열린 대화 이어받기: $code $(cat "$TMP/hist.err")"
  FK="$("$BIN" new --agent-session "$ID" --fork 2> "$TMP/hist.err")" || bad "fork 이어받기: $(cat "$TMP/hist.err")"
  if [ -n "$FK" ]; then
    wait_for 150 '[ "$(rc payloads "$FK" prior_conversation)" != "[]" ]' || true
    expect "fork 이어받기: export_conversation 앞 대화에 그 글" 'len(j) == 1 and not j[0].get("error") and "outside" in (j[0].get("text") or "")' "$(rc payloads "$FK" prior_conversation)"
    OUT="$(ask "$FK" "What single word did you reply with earlier in this conversation? Reply with just that word.")"
    answer_is "$OUT" outside && ok "fork한 대화가 앞 대화를 안다" || bad "fork한 대화의 답: $OUT"
    L="$(rc launch "$FK")"
    expect "fork로 띄운다: --resume <앞 대화> --fork-session --session-id <porchr 세션>" \
      "j[\"resume\"] and any(\"--fork-session\" in a and \"$ID\" in a for a, _ in j[\"groups\"].values())" "$L"
    expect "fork한 대화 id는 porchr 세션 id" "j.get(\"agentSessionId\") == \"$FK\"" "$(rc info "$FK")"
  fi
  # 입력을 닫는다. 질문을 받지 않은 claude -p는 입력이 닫혀도 끝나지 않는다 (2.1.334): 10초 뒤 SIGTERM (porchr도 닫을 때 기한 뒤 끝낸다)
  exec 7>&-
  wait_for 50 '! kill -0 "$HOLD_PID" 2>/dev/null' || { note "질문 없이 떠 있던 claude -p는 입력을 닫아도 끝나지 않는다: SIGTERM"; kill "$HOLD_PID" 2>/dev/null; }
  wait "$HOLD_PID" 2>/dev/null; HOLD_PID=""
  wait_for 50 '[ "$(rc pid_json "$ID")" = null ]' || bad "떠 있던 claude가 끝났는데 pid 파일이 남았다"
  AD="$("$BIN" new --agent-session "$ID" 2> "$TMP/hist.err")" || bad "이어받기: $(cat "$TMP/hist.err")"
  if [ -n "$AD" ]; then
    expect "이어받은 세션의 대화 id는 그 대화" "j.get(\"agentSessionId\") == \"$ID\"" "$(rc info "$AD")"
    OUT="$(ask "$AD" "Reply with exactly one word: pear")"
    answer_is "$OUT" pear || bad "이어받은 턴: $OUT"
    expect "이어받으면 --resume <그 대화>로 띄운다" "j[\"resume\"] and any(\"$ID\" in a and \"--fork-session\" not in a for a, _ in j[\"groups\"].values())" "$(rc launch "$AD")"
    F2="$("$BIN" fork "$AD" 2> "$TMP/hist.err")" || bad "porchr fork: $(cat "$TMP/hist.err")"
    if [ -n "$F2" ]; then
      OUT="$(ask "$F2" "What was the very first word you replied with in this conversation? Reply with just that word.")"
      answer_is "$OUT" outside && ok "porchr fork한 세션이 앞 대화를 안다" || bad "porchr fork 세션의 답: $OUT"
      expect "porchr fork: 새 대화 id = 새 세션 id" "j.get(\"agentSessionId\") == \"$F2\"" "$(rc info "$F2")"
    fi
  fi
}

# ── usage ────────────────────────────────────────────────────────────────────────────────────────────────────────────
scene_usage() {
  local D S U
  D="$(scene_dir usage)"
  S="$("$BIN" new --cwd "$D" --permission-mode manual)" || { bad "porchr new"; return; }
  ask "$S" "Reply with exactly one word: plum" > /dev/null
  expect "턴마다 rate_limit_event → rate_limit 이벤트 (창 이름과 풀리는 때)" 'len(j) >= 1 and all(isinstance(r.get("windows"), list) and r["windows"] for r in j)' "$(rc payloads "$S" rate_limit)"
  U="$("$BIN" usage --json)"
  expect "porchr usage: claude의 값 (출처 event·get_usage)" 'any(a.get("agent") == "claude" and a.get("source") in ("event", "get_usage") for a in j.get("agents", []))' "$U"
}

# ── bg ─────────────────────────────────────────────────────────────────────────────────────────────────────────────────
scene_bg() {
  local D S I
  D="$(scene_dir bg)"
  S="$("$BIN" new --cwd "$D" --permission-mode bypassPermissions)" || { bad "porchr new"; return; }
  ask "$S" "Use the Bash tool with run_in_background set to true to run exactly this command: sleep 15. Do not wait for it and do not check on it. Then reply with exactly one word: started" > /dev/null
  I="$(rc info "$S")"
  expect "턴이 끝나도 백그라운드 작업이 남는다 (backgroundTaskCount ≥ 1, 사용자가 연 턴의 끝 까닭)" 'j.get("state") == "idle" and j.get("backgroundTaskCount", 0) >= 1 and (j.get("turn") or {}).get("opener") == "user" and (j.get("turn") or {}).get("stopReason")' "$I"
  wait_for 400 '[ "$(rc info "$S" | python3 -I -c "import json,sys; j=json.load(sys.stdin); print(j.get(\"backgroundTaskCount\", 0) == 0 and j[\"state\"] == \"idle\")")" = True ]' \
    && ok "작업이 끝나면 0으로 쉰다" || bad "작업이 끝나도 0으로 쉬지 않는다: $(rc info "$S")"
  local TURNS; TURNS="$(rc payloads "$S" turn_ended | python3 -I -c 'import json,sys; print(len(json.load(sys.stdin)))')"
  note "턴 끝 ${TURNS}개, 마지막 턴: $(rc info "$S" | python3 -I -c 'import json,sys; print(json.load(sys.stdin).get("turn"))')"
  if [ "$TURNS" -ge 2 ]; then
    expect "작업 끝 알림으로 claude가 스스로 연 턴은 agent" '(j.get("turn") or {}).get("opener") == "agent"' "$(rc info "$S")"
  fi
}

# ── bgsub ──────────────────────────────────────────────────────────────────────────────────────────────────────────────
scene_bgsub() {
  local D M K GOT
  D="$(scene_dir bgsub)"
  M="$("$BIN" new --cwd "$D" --permission-mode bypassPermissions)" || { bad "porchr new"; return; }
  ask "$M" 'Call the porchr tool session_spawn once, with exactly this message: "Use the Bash tool with run_in_background set to true to run exactly this command: sleep 12; echo mango. Do not wait for it and do not check on it: reply with exactly one word, started, and end your turn. When you are told later that the command ended, reply with exactly one word: the word it printed." Do not wait for the sub session. Then reply with exactly one word: handed. When a result from the sub session comes to you later, reply with exactly one word: noted.' > /dev/null
  K="$(rc rpc session.list '{}' | python3 -I -c 'import json,sys; print(next((i["sessionId"] for i in json.load(sys.stdin) if i.get("parentSessionId")==sys.argv[1]), ""))' "$M")"
  [ -n "$K" ] || { bad "main이 sub를 띄우지 않았다"; return; }
  # main이 받은 글 그대로 (원본의 in 줄)
  received() { "$BIN" raw "$M" | python3 -I -c 'import json,sys; rows=[json.loads(l) for l in sys.stdin if l.strip()]; print("\n=====\n".join(json.dumps(r, ensure_ascii=False) for r in rows if r.get("dir")=="in" and r.get("fromSession")))'; }
  wait_for 450 '[ "$(received | grep -c "result from sub session")" -ge 2 ]' && ok "sub가 스스로 연 턴의 끝도 main에 간다" || bad "둘째 보고가 오지 않았다: $(received | cut -c1-900)"
  GOT="$(received)"
  grep -q 'with 1 background task still running' <<<"$GOT" && grep -q 'This may not be its final result' <<<"$GOT" && ok "첫 보고에 남은 작업 수와 더 온다는 말" || bad "첫 보고: ${GOT:0:900}"
  tail -1 <<<"$GOT" | grep -qi mango && ok "둘째 보고는 작업의 결과" || bad "둘째 보고: $(tail -1 <<<"$GOT" | cut -c1-600)"
  expect "스스로 연 턴에 그 일을 맡긴 main" "(j.get(\"turn\") or {}).get(\"opener\") == \"agent\" and j[\"turn\"].get(\"fromSessionId\") == \"$M\"" "$(rc info "$K")"
}

# ── rewind ───────────────────────────────────────────────────────────────────────────────────────────────────────────
scene_rewind() {
  local D S n R OUT AGENT FK
  D="$(scene_dir rewind)"
  S="$("$BIN" new --cwd "$D" --permission-mode manual)" || { bad "porchr new"; return; }
  # 글을 쓰기 전에 오래 생각하는 턴이어야 그사이 멈출 수 있다 (haiku·low는 생각 없이 바로 쓰기도 한다): 이 세션만 sonnet·high
  "$BIN" spec "$S" --model sonnet --effort high > /dev/null || bad "porchr spec"
  "$BIN" mode "$S" manual > /dev/null 2>&1   # 먼저 띄워 둔다
  n="$(rc replays "$S" | python3 -I -c 'import json,sys; print(len(json.load(sys.stdin)))')"
  "$BIN" prompt "$S" "Before writing anything, work out carefully how many prime numbers are below 300. Then write a long story about a lighthouse keeper with that many words." > /dev/null || bad "질문"
  # 되돌림(그 글의 uuid)이 오자마자 멈추며 되감기를 허락한다
  wait_for 50 '[ "$(rc replays "$S" | python3 -I -c "import json,sys; print(len(json.load(sys.stdin)))")" -gt "$n" ]' || note "되돌림을 보지 못했다"
  R="$(rc rpc session.cancel "{\"sessionId\":\"$S\",\"allowRewind\":true}")" || bad "session.cancel allowRewind: $R"
  wait_for 75 '[ "$(rc payloads "$S" turn_rewound)" != "[]" ] || [ "$(rc state "$S" | python3 -I -c "import json,sys; print(json.load(sys.stdin).get(\"state\"))")" = idle ]' || true
  if [ "$(rc payloads "$S" turn_rewound)" != "[]" ]; then
    ok "멈춘 턴을 되감았다 (turn_rewound)"
    expect "rewind_conversation 답: rewound true, prefillText = 그 글" 'j and j[-1]["subtype"] == "success" and j[-1]["response"].get("rewound") is True and "lighthouse" in j[-1]["response"].get("prefillText", "")' "$(rc control_answers "$S" rewind_conversation)"
    OUT="$(ask "$S" "Did I ask you for anything before this message in this conversation? Answer with exactly one word: yes or no.")"
    answer_is "$OUT" no && ok "되감은 뒤 다음 턴은 그 글을 모른다" || bad "되감은 뒤 다음 턴의 답: $OUT"
    AGENT="$(rc info "$S" | python3 -I -c 'import json,sys; j=json.load(sys.stdin); print(j.get("agentSessionId") or j["sessionId"])')"
    # 대화의 첫 글을 되감았다: Claude Code 기록 목록(porchr agent-sessions)의 첫 글에 무엇이 보이나
    note "첫 글을 되감은 대화의 목록 첫 글: $(cd "$D" && "$BIN" agent-sessions --json | python3 -I -c "import json,sys; print([s.get('firstPrompt') for s in json.load(sys.stdin)['sessions'] if s['agentSessionId'] == '$AGENT'])")"
    # 닫고 이어 띄운(--resume) 프로세스도 그 글을 모른다
    "$BIN" close "$S" > /dev/null || bad "porchr close"
    OUT="$(ask "$S" "Did I ever ask you to write a story in this conversation? Answer with exactly one word: yes or no.")"
    answer_is "$OUT" no && ok "닫고 이어 띄운(--resume) 뒤에도 그 글을 모른다" || bad "이어 띄운 뒤의 답: $OUT"
    # export_conversation은 되감은 갈래만 내보낸다: 세션을 휴지통으로 보낸 뒤 그 대화를 fork로 이어받아 앞 대화를 본다
    rc keep_count "$S"
    "$BIN" rm "$S" > /dev/null || bad "porchr rm"
    FK="$("$BIN" new --agent-session "$AGENT" --fork 2> "$TMP/rewind.err")" || bad "fork 이어받기: $(cat "$TMP/rewind.err")"
    if [ -n "$FK" ]; then
      wait_for 150 '[ "$(rc payloads "$FK" prior_conversation)" != "[]" ]' || true
      expect "export_conversation은 되감은 갈래만 (그 글은 없고 뒤 질문은 있다)" \
        'len(j) == 1 and "lighthouse" not in (j[0].get("text") or "") and "write a story" in (j[0].get("text") or "")' "$(rc payloads "$FK" prior_conversation)"
    fi
  elif [ "$(rc control_answers "$S" rewind_conversation)" != "[]" ]; then
    bad "되감기를 보냈는데 되감지 못했다: $(rc control_answers "$S" rewind_conversation | cut -c1-300)"
  else
    # 생각만 하는 동안 멈추지 못했다 (글·도구 호출이 먼저 왔다): porchr는 규칙대로 되감기를 보내지 않는다. 맞대지 못했으니 어긋남으로
    bad "되감기를 맞대지 못했다 (멈추기 전에 에이전트 글이 왔다, rewind 장면만 다시 돌린다): $(rc payloads "$S" turn_ended | cut -c1-200)"
  fi
}

# ── peer ─────────────────────────────────────────────────────────────────────────────────────────────────────────────
scene_peer() {
  local D S NAME OUT AGENT
  if [ "${PORCHR_REAL_PEER:-}" != 1 ]; then
    note "건너뜀 (PORCHR_REAL_PEER=1일 때만)"
    return
  fi
  D="$(scene_dir peer)"; mkdir -p "$D/sender"
  S="$("$BIN" new --cwd "$D" --permission-mode manual)" || { bad "porchr new"; return; }
  ask "$S" "Reply with exactly one word: ready" > /dev/null
  NAME="porchr-real-peer-$(date +%s)"
  "$BIN" rename "$S" "$NAME" > /dev/null
  AGENT="$(rc info "$S" | python3 -I -c 'import json,sys; j=json.load(sys.stdin); print(j.get("agentSessionId") or j["sessionId"])')"
  wait_for 50 '[ "$(rc pid_json "$AGENT" | python3 -I -c "import json,sys; print((json.load(sys.stdin) or {}).get(\"name\"))")" = "$NAME" ]' || { bad "받는 세션 이름이 pid 파일에 없다"; return; }
  local nraw; nraw="$(rc raw_count "$S")"
  OUT="$(cd "$D/sender" && timeout 180 "$CLAUDE_BIN" -p "Another Claude session on this machine is named exactly \"$NAME\". Use ListAgents to find the row with exactly that name, then use SendMessage to send it this message: ping from porchr real check. Send nothing to any other session; if no row has exactly that name, send nothing. Then reply with: done" --model haiku --effort low --allowedTools "ListAgents,SendMessage" --output-format json < /dev/null 2>&1)"
  RAW_PROCS=$((RAW_PROCS + 1)); RAW_TURNS=$((RAW_TURNS + 1))
  note "보낸 claude: $(cut -c1-200 <<<"$OUT")"
  wait_for 300 '[ "$(rc payloads "$S" agent_output | python3 -I -c "import json,sys; print(any(o.get(\"kind\") == \"peer_message\" for o in json.load(sys.stdin)))")" = True ]' \
    && ok "받은 글이 되돌림(origin.kind = peer)으로 와서 agent_output peer_message로 보인다" || { bad "받은 글이 오지 않았다"; return; }
  wait_for 300 '[ "$(rc payloads "$S" turn_ended | python3 -I -c "import json,sys; print(len(json.load(sys.stdin)))")" -ge 2 ]' || bad "받은 글로 연 턴이 끝나지 않았다"
  expect "command_lifecycle started → 되돌림 → result → completed" \
    'j.index("command_lifecycle") < j.index("user") < j.index("result") < len(j) - 1 - j[::-1].index("command_lifecycle")' \
    "$(rc out_types "$S" "$nraw" | python3 -I -c 'import json,sys; print(json.dumps([t.split(":")[0] for t in json.load(sys.stdin) if t.split(":")[0] in ("command_lifecycle", "user", "result")]))')"
  expect "되돌림의 origin: kind peer, from, name" 'any((r.get("origin") or {}).get("kind") == "peer" and (r["origin"].get("from") or "") for r in j)' "$(rc replays "$S")"
}

for SCENE in "${SCENES[@]}"; do
  echo "== $SCENE"
  "scene_$SCENE"
done

SCENE="끝"
[ "$(settings_sum)" = "$SETTINGS_BEFORE" ] && ok "사용자 Claude 설정 파일은 그대로" || bad "사용자 Claude 설정 파일이 바뀌었다: $SETTINGS_BEFORE → $(settings_sum)"
COUNT="$(rc count "$PROJECT_PREFIX")"
echo "실제 claude 셈 ($CLAUDE_VERSION): $COUNT, 이 스크립트가 바로 띄운 claude 프로세스 $RAW_PROCS (--version 포함)·그 턴 $RAW_TURNS"
if [ ${#FAILED[@]} = 0 ]; then
  REAL_PASSED=1
  echo "PASS"
else
  echo "어긋난 것 ${#FAILED[@]}:"
  printf '  %s\n' "${FAILED[@]}"
  exit 1
fi
