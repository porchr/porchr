#!/bin/bash
# 가짜 claude로 코어를 끝까지 돌려 본다. 사용량이 들지 않는다.
# 확인: 질문과 글(CLI로), 여러 턴, 권한 요청, 턴 중단, 옆 클라이언트, 코어 재시작 일부, 권한 모드 옵션, 처음 실행 답(porchr setup, 정하는 순서, 처음 띄울 때 정하기),
#       환경 변수 정리, 세션 지우기(session.delete. 뒤에서 지우기·지우는 중인 세션 막기·코어가 죽으면 마저 지우기 porchr#25·#11),
#       열린 파일 한도(porchr#31: soft를 hard까지),
#       에이전트 입출력 그대로(agent_launch, pass_env, agent_output, 서브에이전트, 그림 결과, 거절 글)
#       세션을 넘는 검색(턴이 끝나면 바로 찾힌다, 종류·범위, 서브에이전트, 에이전트 출력, 지우면 빠진다, reindex)
#       저장 형식(실행 머리줄, 바이트 그대로, by·client, 계정 정보, 압축·raw_keep_days, 모르는 형식, 섞인 세션)
#       /clear 새 세션(턴 끝에서 가르기, 프로세스·MCP 요청·캔버스 알림 넘기기, 다시 띄우면 세션마다 자기 대화)
#       Claude Code 자체 세션끼리 메시지(되돌림은 겹치지 않고, 받은 글로 연 턴에 받은 글이 보인다)
#       사용량 한도 자동 이어 가기(기다리기·이어 가기·상한·취소·코어 다시 띄우기·끄기)
#       구독 사용량 모으기(usage.get·usage.changed·usage.json·porchr usage, 모델 표시 이름 modelName), 머리줄 ctx를 첫 답부터·구독 사용량 새로 고침(get_context_usage, 구독·usage.get 때 get_usage)
#       에이전트 세션 이어받기·fork(목록, 이어받기·앞 대화, taken, 다른 곳에서 열림 → fork, session.fork, 다시 fork, 기록 없음, 출처와 옛 세션 채우기 porchr#10)
#       보낸 글 목록(porchr#26: prompt_history.list, 사용자가 보낸 글만·이 세션 먼저·같은 글 하나·범위·찾는 말·턴이 도는 중에도)
#       멈춘 턴 되감기(porchr#27: allowRewind로 멈춘 턴의 글을 되돌리는 조건, rewind_conversation 대상, turn_rewound, 되감지 못하면 그대로)
#       세션별 토큰(porchr#28: 턴마다 model_usage_since_last_result를 더한다, turn_ended·session.json·SessionInfo, 다시 띄우기, 옛 세션 채우기, 옛 CLI)
#       질문에 붙인 그림(porchr#30: 세션 폴더 images/, 기록의 resource_link, claude에 base64 그림 블록, 원본 그대로, 되돌림, 받을 수 없는 그림, CLI --image)
#       로그인(porchr#6: porchr login은 claude auth login을 그대로, 같은 환경 규칙·pass_env, 종료 코드, 코어를 띄우지 않음)
#       세션 agent spec(모델·effort: 설정 파일 기본값과 출처, 띄울 때·이어 갈 때 인자, 모델 목록 기억, session.spec.set을 보내는 때와 차례·거절·
#       맞대기, sub·흐름 단계·fork 물려받기)
#       에이전트 상태(porchr#43: agents.get·agents.check·agents.changed, 코어가 뜰 때 판·로그인·세션 없이 모델 목록, 로그인 안 됨·찾지 못함)
# 섞인 세션(옛 porchr로 쓰고 새 porchr로 이어가기)은 PORCHR_OLD_BIN=<옛 판 porchr 바이너리>일 때만 (이름이 porchr여야 데몬을 띄운다)
# 실행: bash tests/e2e_fake.sh   (먼저 cargo build. 다른 바이너리로 돌리려면 PORCHR_BIN=…)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${PORCHR_BIN:-$ROOT/target/debug/porchr}"
# 임시 폴더: 다 지나면 지우고 실패하면 남긴다. 앞 회차가 SIGKILL로 끊겨 남긴 시험 코어는 먼저 끈다 (tests/test_tmp.sh)
. "$ROOT/tests/test_tmp.sh"
TMP="$(test_tmp_new porchr-e2e "$BIN")"
SANDBOX="$TMP/sandbox"; mkdir -p "$SANDBOX"
export PORCHR_SOCKET="$TMP/core.sock" PORCHR_STATE_DIR="$TMP/state" PORCHR_DATA_DIR="$TMP/data"
export PORCHR_CLAUDE_BIN="$ROOT/tests/fake_claude.py"
# 코어가 뜰 때의 확인이 사용자의 grok·agy를 띄우지 않게 (e2e_grok.sh·e2e_antigravity.sh가 본다)
export PORCHR_GROK_BIN=/no-such-dir/grok PORCHR_ANTIGRAVITY_BIN=/no-such-dir/agy
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl"
export PORCHR_FAKE_ARGV_LOG="$TMP/argv.log" PORCHR_FAKE_ENV_LOG="$TMP/env.log"
# 사용자의 실제 설정(~/.config/porchr/config.toml)이 시험에 끼어들지 않게 한다
export PORCHR_CONFIG="$TMP/config.toml"
# 구독 사용량 새로 고침(구독·usage.get 때 떠 있는 claude에 get_usage)의 간격을 길게: 다른 장면의 사용량 값·받은 때·제어 요청 수를
# 흔들지 않게. 그 장면만 줄인다 (받은 값이 없을 때의 첫 묻기는 그대로 일어난다)
export PORCHR_TEST_USAGE_REFRESH_MS=3600000
# 에이전트 기록: 코어는 띄운 claude가 보는 자리를 읽는다 (CLAUDE_CONFIG_DIR는 자식에게 빼므로 $HOME/.claude). 사용자의 진짜
# ~/.claude를 시험이 읽거나 쓰지 않게 HOME과 CLAUDE_CONFIG_DIR를 $TMPDIR 아래 시험 폴더의 빈 폴더 하나로. 가짜 claude는 거기에 기록을 쓴다 (첫 글부터)
export HOME="$TMP/home" CLAUDE_CONFIG_DIR="$TMP/home/.claude" PORCHR_FAKE_HISTORY=1
mkdir -p "$HOME"
# 글을 맞대는 시험은 한국어로 (lang이 없으면 영어). 설정을 쓸 때마다 맨 위에 둔다
KO='lang = "ko"\n'
printf "$KO" > "$PORCHR_CONFIG"
# 코어가 자식에게 넘기면 안 되는 변수를 일부러 심는다
export CLAUDECODE=1 ANTHROPIC_API_KEY=fake-key HERDR_PANE_ID=fake ORCA_PANE_KEY=fake TMUX=/tmp/fake,1,0 TMUX_PANE=%9

pass() { echo "  ok  $*"; }
fail() {
  echo "FAIL: $*"
  echo "--- core.log (끝 20줄)"; tail -20 "$TMP/state/logs/core.log" 2>/dev/null || true
  exit 1
}
cleanup() { "$BIN" stop >/dev/null 2>&1 || true; test_tmp_done "$TMP" "${E2E_PASSED:-}"; }
trap cleanup EXIT

echo "임시 폴더: $TMP"
STATUS="$("$BIN" status)"; grep -q "꺼져 있음" <<<"$STATUS" || fail "처음엔 코어가 꺼져 있어야 한다"
"$BIN" status --json | grep -q '"core":{"running":false}' || fail "꺼진 코어의 status --json"
SID="$("$BIN" new --cwd "$SANDBOX")"
STATUS="$("$BIN" status)"; grep -q "실행 중" <<<"$STATUS" || fail "new가 코어를 자동으로 띄워야 한다"
pass "new가 코어를 자동으로 띄움 (세션 ${SID:0:8})"
# 설치 스크립트가 읽는 모양
python3 - "$("$BIN" status --json)" "$("$BIN" --version)" "$PORCHR_SOCKET" <<'PY' || fail "porchr status --json"
import json, sys
s, ver, sock = json.loads(sys.argv[1]), sys.argv[2].split()[1], sys.argv[3]
assert s["porchr"] == ver and s["core"]["running"] and s["core"]["version"] == ver, s
assert s["core"]["protocol"] >= 1 and s["core"]["agents"] == ["antigravity", "claude", "grok"] and s["sessions"] == 1 and s["inTurn"] == 0, s
assert s["socket"] == sock, s
PY
# 붙기만 하고 말이 통하지 않는 코어(판이 다른 코어 등)도 돌고 있는 것으로 (설치 스크립트가 지우기를 멈추게)
python3 -I -c '
import os, socket, sys
p = sys.argv[1]
s = socket.socket(socket.AF_UNIX); s.bind(p); s.listen(4)
print("ready", flush=True)
for _ in range(4):
    c, _ = s.accept(); c.close()
' "$TMP/mute.sock" > "$TMP/mute.out" 2>&1 < /dev/null &
MUTE=$!
trap 'kill "$MUTE" 2>/dev/null || true; cleanup' EXIT
for _ in $(seq 1 50); do [ -S "$TMP/mute.sock" ] && break; sleep 0.05; done
MJ="$(PORCHR_SOCKET="$TMP/mute.sock" "$BIN" status --json)" || fail "말이 통하지 않는 코어에도 status --json은 JSON을 낸다"
kill "$MUTE" 2>/dev/null || true
trap cleanup EXIT
grep -q '"running":true' <<<"$MJ" && grep -q '"error":' <<<"$MJ" || fail "붙었으면 running, 까닭은 error: $MJ"
pass "porchr status --json (설치 스크립트가 읽는다, 말이 통하지 않는 코어도 running)"

# 옆 클라이언트가 같은 이벤트를 받는다
"$BIN" events "$SID" --follow --text > "$TMP/follow.txt" &
FOLLOW=$!
sleep 0.3
"$BIN" prompt "$SID" "암호는 '바나나'야. 'ok'라고만 답해." --wait > "$TMP/turn1.txt"
"$BIN" prompt "${SID:0:8}" "암호가 뭐였지? 단어 하나로만 답해." --wait > "$TMP/turn2.txt"
sleep 0.3
kill "$FOLLOW" 2>/dev/null || true
wait "$FOLLOW" 2>/dev/null || true

grep -q "^ok" "$TMP/turn1.txt" || fail "턴 1 답에 ok가 없다: $(cat "$TMP/turn1.txt")"
grep -q "구독 로그인" "$TMP/turn1.txt" || fail "턴 1에 구독 로그인 상태가 보여야 한다"
pass "질문 → 글이 흘러나오고 구독 로그인이 보임"
grep -q "바나나" "$TMP/turn2.txt" || fail "턴 2 답에 바나나가 없다"
pass "두 번째 턴 (세션 id 앞 8글자로 보냄)"
grep -q "바나나" "$TMP/follow.txt" || fail "follow 클라이언트가 턴 2를 못 받았다"
[ "$(grep -c '\[턴 끝\]' "$TMP/follow.txt")" = 2 ] || fail "follow 클라이언트의 턴 끝이 2개가 아니다"
pass "옆 클라이언트도 같은 이벤트를 받음"

# 저장소에서 다시 읽기
"$BIN" events "$SID" > "$TMP/all.jsonl"
[ "$(grep -c '"kind":"turn_ended"' "$TMP/all.jsonl")" = 2 ] || fail "저장된 turn_ended가 2개가 아니다"
SEQS="$(python3 -I -c 'import json,sys; s=[json.loads(l)["seq"] for l in open(sys.argv[1])]; print("ok" if s==list(range(1,len(s)+1)) else s)' "$TMP/all.jsonl")"
[ "$SEQS" = ok ] || fail "seq가 1부터 빈틈없이 늘어나야 한다: $SEQS"
LAST="$(wc -l < "$TMP/all.jsonl" | tr -d ' ')"
"$BIN" events "$SID" --after "$((LAST - 2))" > "$TMP/tail.jsonl"
[ "$(wc -l < "$TMP/tail.jsonl" | tr -d ' ')" = 2 ] || fail "--after 뒤의 이벤트가 2개가 아니다"
pass "저장소: seq 1~$LAST 빈틈없음, --after로 이어받기"
# 도는 턴의 응답 길이 (porchr#8)는 기록에 남지 않는 알림이다 (session.turn_progress): 저장한 이벤트에 없고 글 출력에도 빈 상태 줄이 끼지 않는다
grep -q 'turnChars' "$TMP/all.jsonl" && fail "응답 길이가 이벤트 기록에 남았다"
grep -qx '\[상태\] *' "$TMP/turn1.txt" "$TMP/follow.txt" && fail "빈 상태 줄이 찍혔다"
pass "응답 길이는 이벤트 기록에 남지 않음, 글 출력에 빈 상태 줄 없음"

# 슬래시 명령: initialize의 설명·인자 힌트, 새 세션은 첫 질문 전에 기억한 목록을 받는다
python3 -I -c '
import json,sys
ls=[json.loads(l) for l in open(sys.argv[1]) if "\"available_commands_update\"" in l]
c={x["name"]:x for x in ls[-1]["payload"]["availableCommands"]}
assert c["compact"]["input"]["hint"].startswith("<optional"), c["compact"]
assert c["clear"]["_meta"]["porchr"]["aliases"]==["reset","new"]
assert c["compact"]["description"].startswith("Free up context")
' "$TMP/all.jsonl" || fail "슬래시 명령 목록에 설명·인자 힌트·별칭이 없다"
SID2="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" events "$SID2" > "$TMP/new2.jsonl"
head -1 "$TMP/new2.jsonl" | grep -q '"kind":"available_commands_update"' || fail "새 세션은 기억한 명령 목록을 바로 받아야 한다"
grep -q '"name":"compact"' "$TMP/new2.jsonl" || fail "기억한 목록에 compact가 없다"
[ -s "$TMP/state/commands.json" ] || fail "명령 목록 기억 파일이 없다"
"$BIN" rm "$SID2" > /dev/null
pass "슬래시 명령: 설명·인자 힌트·별칭, 새 세션은 첫 질문 전에 기억한 목록"

# 환경 변수
[ -s "$TMP/env.log" ] || fail "가짜 claude가 환경 변수 기록을 남기지 않았다"
grep -qv '^\[\]$' "$TMP/env.log" && fail "막아야 할 환경 변수가 새어 들어갔다: $(cat "$TMP/env.log")"
pass "CLAUDE*·ANTHROPIC*·HERDR_*·ORCA_*·TMUX가 자식에게 안 넘어감"

# 세션 이름 (session.rename): 사용자가 정한 이름이 자동 이름(CLI 제목)을 이기고, 이름 없이 부르면 자동 이름으로. 코어를 다시 띄워도 남는다.
# 가짜 claude의 제목은 첫 질문의 첫 줄이다 (진짜는 요약한 제목. porchr는 첫 질문을 이름으로 쓰지 않고 CLI 제목만)
NAME="$("$BIN" rename "${SID:0:8}" "  바나나" 세션 " ")"; [ "$NAME" = "바나나 세션" ] || fail "porchr rename은 다듬은 새 이름을 찍는다: $NAME"
grep "$SID" <<<"$("$BIN" ls)" | grep -q '"바나나 세션"$' || fail "porchr ls에 바꾼 이름: $("$BIN" ls)"
"$BIN" events "$SID" --text > "$TMP/renamed.txt"
grep -q "\[세션 이름 바꿈\] 바나나 세션 (사용자가 정함, 앞 이름 암호는 '바나나'야" "$TMP/renamed.txt" || fail "session_renamed 글 한 줄: $(grep '이름' "$TMP/renamed.txt")"
grep -q "\[세션 이름 바꿈\] 암호는 '바나나'야. 'ok'라고만 답해. (에이전트 제목, 앞 이름 -)" "$TMP/renamed.txt" || fail "자동 이름은 CLI 제목 (출처 agent): $(grep '이름' "$TMP/renamed.txt")"
AUTO="$("$BIN" rename "$SID")"; [[ "$AUTO" == "암호는 '바나나'야"* ]] || fail "이름 없이 부르면 자동 이름(CLI 제목)으로: $AUTO"
"$BIN" rename "$SID" 바나나 세션 > /dev/null
"$BIN" rename 없는세션 이름 > /dev/null 2>&1 && fail "없는 세션의 이름은 바꾸지 못한다"
pass "porchr rename: 새 이름을 찍고 ls·이벤트에 보인다, 이름 없이 부르면 자동 이름으로"

# 코어를 다시 띄우면 세션이 돌아오고, 다음 질문은 --resume으로 띄운다
"$BIN" stop > /dev/null
LS="$("$BIN" ls)"; grep "$SID" <<<"$LS" | grep -q exited || fail "재시작 뒤 세션이 exited로 돌아와야 한다: $LS"
grep "$SID" <<<"$LS" | grep -q '"바나나 세션"$' || fail "바꾼 이름은 코어를 다시 띄워도 남는다: $LS"
# 뒤의 검색 시험은 자동 이름을 본다
[[ "$("$BIN" rename "$SID")" == "암호는"* ]] || fail "자동 이름으로 되돌리기"
"$BIN" prompt "$SID" "다시 왔어" --wait > "$TMP/turn3.txt"
head -1 "$TMP/argv.log" | grep -q -- '"--session-id"' || fail "첫 프로세스는 --session-id로 떠야 한다"
sed -n 2p "$TMP/argv.log" | grep -q -- '"--resume"' || fail "재시작 뒤 프로세스는 --resume으로 떠야 한다"
grep -q -- '"--permission-prompt-tool", "stdio"' "$TMP/argv.log" || fail "--permission-prompt-tool stdio가 없다"
grep -q -- '"--prompt-suggestions", "true"' "$TMP/argv.log" || fail "다음 질문 추천(--prompt-suggestions)은 기본으로 켠다"
grep -q -- '--permission-mode' "$TMP/argv.log" && fail "--permission-mode를 넘기면 안 된다 (settings.json이 정한다)"
pass "코어 재시작 → 세션 복원 → --resume으로 이어감"

# 도우미: 권한 요청이 올 때까지 기다렸다가 답한다 / 상태가 될 때까지 기다린다 (최대 5초)
answer() {
  local what="$1" sid="$2"; shift 2
  for _ in $(seq 1 100); do
    "$BIN" "$what" "$sid" "$@" > /dev/null 2>&1 && return 0
    sleep 0.05
  done
  return 1
}
wait_state() {
  for _ in $(seq 1 100); do
    LS="$("$BIN" ls)"; grep "$1" <<<"$LS" | grep -q " $2 " && return 0
    sleep 0.05
  done
  return 1
}

# 권한 요청 → 다른 클라이언트가 허용/거절 → claude에 그대로 간다
"$BIN" stop > /dev/null
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/permission_stdio.jsonl"
SID2="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$SID2" "target.txt를 allowed로 바꿔줘" --wait > "$TMP/perm1.txt" &
P=$!
wait_state "$SID2" awaiting_permission || fail "awaiting_permission 상태가 되어야 한다"
LS="$("$BIN" ls)"; grep "$SID2" <<<"$LS" | grep -q "권한대기=1" || fail "ls에 기다리는 요청이 보여야 한다: $LS"
answer allow "$SID2" || fail "allow가 성공해야 한다"
wait "$P"
grep -q "\[권한 요청\] Write" "$TMP/perm1.txt" || fail "권한 요청이 보여야 한다"
grep -q "\[권한\] allow (porchr-cli)" "$TMP/perm1.txt" || fail "허용이 이벤트로 보여야 한다: $(cat "$TMP/perm1.txt")"
grep -q '"behavior":"allow"' "$TMP/state/sessions/$SID2/raw.jsonl" || fail "claude에 allow를 보내야 한다"
"$BIN" allow "$SID2" > /dev/null 2>&1 && fail "기다리는 요청이 없으면 allow가 실패해야 한다"
"$BIN" prompt "$SID2" "이번엔 denied로 바꿔줘" --wait > "$TMP/perm2.txt" &
P=$!
answer deny "$SID2" --message "그건 안 돼" || fail "deny가 성공해야 한다"
wait "$P"
grep -q "\[권한\] deny (porchr-cli) 그건 안 돼" "$TMP/perm2.txt" || fail "거절이 이유와 함께 보여야 한다: $(cat "$TMP/perm2.txt")"
grep -q '"behavior":"deny","message":"그건 안 돼"' "$TMP/state/sessions/$SID2/raw.jsonl" || fail "claude에 deny와 이유를 보내야 한다"
pass "권한 요청 → awaiting_permission → 다른 클라이언트가 allow/deny → claude에 전달"

# 턴 도중 중단 → cancelled, 같은 프로세스로 다음 턴
"$BIN" stop > /dev/null
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/interrupt.jsonl" PORCHR_FAKE_DELAY=0.05
SID3="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" cancel "$SID3" > /dev/null 2>&1 && fail "턴이 없으면 cancel이 실패해야 한다"
"$BIN" prompt "$SID3" "1부터 400까지 써줘" --wait > "$TMP/cancel1.txt" &
P=$!
sleep 1
"$BIN" cancel "$SID3" > /dev/null || fail "cancel이 성공해야 한다"
wait "$P"
grep -q "\[턴 끝\] cancelled" "$TMP/cancel1.txt" || fail "중단된 턴은 cancelled로 끝나야 한다: $(tail -3 "$TMP/cancel1.txt")"
"$BIN" prompt "$SID3" "'ok'라고만 답해." --wait > "$TMP/cancel2.txt"
grep -q "^ok" "$TMP/cancel2.txt" || fail "중단 뒤 다음 턴이 돌아야 한다: $(cat "$TMP/cancel2.txt")"
[ "$(grep -c "세션 $SID3: claude 시작" "$TMP/state/logs/core.log")" = 1 ] || fail "중단 뒤에도 같은 프로세스여야 한다"
pass "턴 도중 cancel → cancelled, 같은 프로세스로 다음 턴"

# 도는 턴의 응답 길이 (porchr#8): 그 세션을 구독한 연결에 기록에 남지 않는 알림 session.turn_progress로 온다 (이벤트가 아니다).
# 줄 사이가 0.05초라 알림마다 사이가 넉넉하다. 턴이 끝난 뒤 붙는 연결은 낡은 값을 받지 않는다
# progress_sub <세션> turn|late <준비 파일>: turn은 지금부터 구독해 턴 끝까지, late는 처음부터 구독해 1초 조용할 때까지 받은 값을 찍는다
progress_sub() {
  python3 -I - "$PORCHR_SOCKET" "$1" "$2" "$3" <<'PY'
import json, socket, sys
sock, sid, mode, ready = sys.argv[1:5]
s = socket.socket(socket.AF_UNIX); s.connect(sock); s.settimeout(30 if mode == "turn" else 1)
params = {"sessionId": sid} if mode == "turn" else {"sessionId": sid, "afterSeq": 0}
s.sendall((json.dumps({"jsonrpc": "2.0", "id": 1, "method": "events.subscribe", "params": params}) + "\n").encode())
buf, got = b"", []
try:
    while True:
        chunk = s.recv(65536)
        if not chunk:
            sys.exit(1)
        buf += chunk
        while b"\n" in buf:
            line, buf = buf.split(b"\n", 1)
            m = json.loads(line)
            if m.get("id") == 1:
                open(ready, "w").write("ok")
            elif m.get("method") == "session.turn_progress":
                assert m["params"]["sessionId"] == sid and set(m["params"]) == {"sessionId", "turnChars"}, m
                got.append(m["params"]["turnChars"])
            elif m.get("method") == "event":
                assert "turnChars" not in json.dumps(m["params"]), m
                if mode == "turn" and m["params"]["kind"] == "turn_ended":
                    print(json.dumps(got))
                    sys.exit(0)
except socket.timeout:
    if mode == "turn":
        sys.exit(1)
print(json.dumps(got))
PY
}
SIDP="$("$BIN" new --cwd "$SANDBOX")"
rm -f "$TMP/progress.ready"
progress_sub "$SIDP" turn "$TMP/progress.ready" > "$TMP/progress.txt" &
PS=$!
for _ in $(seq 1 100); do [ -s "$TMP/progress.ready" ] && break; sleep 0.05; done
"$BIN" prompt "$SIDP" "1부터 400까지 써줘" --wait > /dev/null
wait "$PS" || fail "구독한 연결이 턴 끝까지 받아야 한다"
python3 -I -c 'import json,sys; v=json.load(open(sys.argv[1])); assert len(v) >= 2 and v == sorted(set(v)) and v[-1] == 863, v' "$TMP/progress.txt" \
  || fail "응답 길이 알림은 늘어나기만 하고 턴의 마지막 값이 863 (녹음 시험의 표): $(cat "$TMP/progress.txt")"
progress_sub "$SIDP" late "$TMP/progress.ready" > "$TMP/progress-late.txt" || fail "턴이 끝난 뒤 붙는 연결"
[ "$(cat "$TMP/progress-late.txt")" = "[]" ] || fail "턴이 끝난 뒤 붙는 연결은 낡은 값을 받지 않는다: $(cat "$TMP/progress-late.txt")"
"$BIN" events "$SIDP" | grep -q turnChars && fail "응답 길이가 이벤트 기록에 남았다"
pass "응답 길이 알림 session.turn_progress: 구독한 연결에 늘어나며 오고, 기록에 남지 않고, 턴 뒤에 붙으면 오지 않음"

# 세션 밖 알림은 seq가 없다: 읽지 않는 연결은 코어 쪽 한도(보낼 줄 1024 + 버스 1024 + 소켓)를 넘게 쌓이면 오래된 것부터 버려지고, 그 자리에
# changes.missed(버린 수)가 하나 온다. 그 뒤 알림은 이어서 온다 (마지막 이름 바꾸기까지)
python3 -I - "$PORCHR_SOCKET" "$SIDP" <<'PY' > "$TMP/missed.txt" || fail "읽지 않던 연결에 changes.missed: $(cat "$TMP/missed.txt")"
import json, socket, sys, threading
sock, sid = sys.argv[1:3]
N = 3000
frozen = socket.socket(socket.AF_UNIX); frozen.connect(sock)
w = socket.socket(socket.AF_UNIX); w.connect(sock)
reqs = "".join(json.dumps({"jsonrpc": "2.0", "id": i, "method": "session.rename", "params": {"sessionId": sid, "title": f"t{i}"}}) + "\n" for i in range(1, N + 1))
# 보내며 읽는다: 답을 읽지 않으면 코어가 이 연결의 다음 요청을 읽지 않는다 (연결마다 차례대로 답한다)
threading.Thread(target=w.sendall, args=(reqs.encode(),), daemon=True).start()
buf, answered = b"", 0
while answered < N:
    chunk = w.recv(1 << 16)
    assert chunk, "코어가 연결을 닫았다"
    buf += chunk
    while b"\n" in buf:
        line, buf = buf.split(b"\n", 1)
        m = json.loads(line)
        if "id" in m:
            assert "result" in m, m
            answered += 1
w.sendall((json.dumps({"jsonrpc": "2.0", "id": 0, "method": "session.rename", "params": {"sessionId": sid, "title": None}}) + "\n").encode())
frozen.settimeout(2)
buf, seen = b"", []
try:
    while True:
        chunk = frozen.recv(1 << 16)
        if not chunk:
            break
        buf += chunk
        while b"\n" in buf:
            line, buf = buf.split(b"\n", 1)
            m = json.loads(line)
            if m.get("method") == "changes.missed":
                seen.append(("missed", m["params"]["missed"]))
            elif m.get("method") == "sessions.changed" and m["params"]["sessionId"] == sid:
                seen.append(("title", m["params"].get("title")))
except socket.timeout:
    pass
missed = [i for i, (k, _) in enumerate(seen) if k == "missed"]
titles = [v for k, v in seen if k == "title"]
print(json.dumps({"missed": [seen[i][1] for i in missed], "first": missed[:1], "titles": len(titles), "last": titles[-2:]}))
assert missed and all(seen[i][1] > 0 for i in missed), "changes.missed가 와야 한다"
assert ("title", f"t{N}") in seen[missed[-1]:], "버린 뒤의 알림은 이어서 온다"
assert len(titles) < N, "버린 것이 있다"
PY
pass "읽지 않던 연결: 버려진 세션 밖 알림 자리에 changes.missed, 뒤 알림은 이어서 ($(cat "$TMP/missed.txt"))"

# 권한을 기다리는 중에 중단 → 에이전트가 요청을 거두고(control_cancel_request) 턴이 cancelled로 끝난다
"$BIN" stop > /dev/null
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/permission_stdio.jsonl" PORCHR_FAKE_DELAY=0.002
SID4="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$SID4" "target.txt를 바꿔줘" --wait > "$TMP/cancel3.txt" &
P=$!
wait_state "$SID4" awaiting_permission || fail "awaiting_permission이 되어야 한다"
"$BIN" cancel "$SID4" > /dev/null || fail "권한 대기 중에도 cancel이 되어야 한다"
wait "$P"
grep -q "\[권한\] cancelled (agent)" "$TMP/cancel3.txt" || fail "에이전트가 거둔 요청은 cancelled로 닫혀야 한다: $(cat "$TMP/cancel3.txt")"
grep -q "\[턴 끝\] cancelled" "$TMP/cancel3.txt" || fail "턴이 cancelled로 끝나야 한다"
LS="$("$BIN" ls)"; grep "$SID4" <<<"$LS" | grep -q "권한대기" && fail "남은 권한 요청이 없어야 한다"
pass "권한 대기 중 cancel → 요청이 cancelled로 닫히고 턴도 cancelled"
# 그 턴은 에이전트 글 없이 끝났다: handoff --last는 거절하고 까닭은 "끝난 턴에 글이 없다"
OUT="$("$BIN" handoff "$SID4" --last 2>&1)" && fail "글 없이 끝난 턴은 넘기지 않는다: $OUT"
grep -q "마지막으로 끝난 턴(cancelled)은 마지막 도구 호출 뒤에 에이전트 글이 없다" <<<"$OUT" || fail "거절 까닭: $OUT"
SIDN="$("$BIN" new --cwd "$SANDBOX")"
OUT="$("$BIN" handoff "$SIDN" --last 2>&1)" && fail "끝난 턴이 없으면 넘기지 않는다: $OUT"
grep -q "아직 끝난 턴이 없다" <<<"$OUT" || fail "거절 까닭 (턴 없음): $OUT"
"$BIN" rm "$SIDN" > /dev/null
pass "handoff --last 거절 까닭: 끝난 턴이 없다 / 끝난 턴(cancelled)에 에이전트 글이 없다"

# 권한 모드 옵션: 세션 옵션 > porchr 설정 > 없음(settings.json)
"$BIN" stop > /dev/null
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl" PORCHR_FAKE_ARGV_LOG="$TMP/argv-mode.log"
printf "$KO"'[claude]\ndefault_permission_mode = "plan"\n' > "$PORCHR_CONFIG"
SID_CFG="$("$BIN" new --cwd "$SANDBOX")"
SID_OPT="$("$BIN" new --cwd "$SANDBOX" --permission-mode auto)"
"$BIN" new --cwd "$SANDBOX" --permission-mode yolo > /dev/null 2>&1 && fail "모르는 권한 모드는 거절해야 한다"
"$BIN" prompt "$SID_CFG" "hi" --wait > /dev/null
"$BIN" prompt "$SID_OPT" "hi" --wait > /dev/null
grep -q -- '"--permission-mode", "plan"' "$TMP/argv-mode.log" || fail "설정의 기본값(plan)이 넘어가야 한다: $(cat "$TMP/argv-mode.log")"
grep -q -- '"--permission-mode", "auto"' "$TMP/argv-mode.log" || fail "세션 옵션(auto)이 설정보다 먼저다"
LS="$("$BIN" ls)"; grep "$SID_OPT" <<<"$LS" | grep -q "권한모드=auto" || fail "ls에 권한 모드가 보여야 한다: $LS"
printf "$KO"'[claude]\ndefault_permision_mode = "plan"\n' > "$PORCHR_CONFIG"
"$BIN" new --cwd "$SANDBOX" > /dev/null 2>&1 && fail "설정 파일의 오타는 오류로 알려야 한다"
printf "$KO" > "$PORCHR_CONFIG"
pass "권한 모드: 세션 옵션 > porchr 설정 > settings.json, 모르는 값과 설정 오타는 거절"
"$BIN" stop > /dev/null
"$BIN" prompt "$SID_OPT" "hi" --wait > /dev/null
tail -1 "$TMP/argv-mode.log" | grep -q -- '"--resume"' || fail "이어가기여야 한다"
tail -1 "$TMP/argv-mode.log" | grep -q -- '"--permission-mode", "auto"' || fail "이어가기도 같은 권한 모드로 떠야 한다"
pass "이어가기도 같은 권한 모드"

# 처음 실행 답: 세션 옵션 > 설정 파일 > 처음 실행 답 > 없음. 모드는 claude를 처음 띄울 때 정한다
"$BIN" stop > /dev/null
export PORCHR_FAKE_ARGV_LOG="$TMP/argv-setup.log"
SID_EARLY="$("$BIN" new --cwd "$SANDBOX")"
R="$("$BIN" setup < /dev/null)"
grep -q "처음 실행 답: 아직 고르지 않았다" <<<"$R" || fail "답이 없으면 그렇게 보인다: $R"
grep -q "새 세션: 넘기지 않는다" <<<"$R" || fail "답도 설정도 없으면 넘기지 않는다: $R"
grep -q "1\. manual" <<<"$R" && grep -q "2\. auto" <<<"$R" && grep -q "3\. bypass" <<<"$R" || fail "셋을 manual → auto → bypass로: $R"
grep -q "sandboxed container/VM" <<<"$R" || fail "bypass 줄에 Claude Code의 경고: $R"
grep -q "조작 플러그인 (처음 실행 답): 아직 고르지 않았다" <<<"$R" || fail "조작 플러그인 답이 없으면 그렇게 보인다: $R"
[ -e "$TMP/state/setup.json" ] && fail "입력 없이 끝나면 아무것도 기억하지 않는다"
"$BIN" setup --permission-mode plan > /dev/null 2>&1 && fail "창에 없는 모드는 setup으로 고르지 않는다 (설정 파일·세션 옵션으로)"
"$BIN" setup --permission-mode bypass > /dev/null || fail "setup --permission-mode bypass"
grep -q '"bypass"' "$TMP/state/setup.json" || fail "답은 state 폴더에: $(cat "$TMP/state/setup.json")"
R="$("$BIN" setup < /dev/null)"; grep -q "새 세션: bypassPermissions (처음 실행 답)" <<<"$R" || fail "답이 새 세션의 모드: $R"
"$BIN" prompt "$SID_EARLY" "hi" --wait > /dev/null
tail -1 "$TMP/argv-setup.log" | grep -q -- '"--permission-mode", "bypassPermissions"' || fail "답하기 전에 만든 세션도 처음 띄울 때 답을 쓴다: $(tail -1 "$TMP/argv-setup.log")"
"$BIN" events "$SID_EARLY" > "$TMP/early.jsonl"
python3 -I - "$TMP/early.jsonl" <<'PY' || fail "agent_launch의 권한 모드 갈래에 출처(setup): $(grep agent_launch "$TMP/early.jsonl")"
import json, sys
launch = [json.loads(l)["payload"] for l in open(sys.argv[1]) if '"kind":"agent_launch"' in l]
g = [a for a in launch[-1]["args"] if a["group"] == "permission_mode"]
assert g == [{"group": "permission_mode", "args": ["--permission-mode", "bypassPermissions"], "origin": "setup"}], g
PY
LS="$("$BIN" ls)"; grep "$SID_EARLY" <<<"$LS" | grep -q "권한모드=bypassPermissions" || fail "ls에 정한 모드: $LS"
"$BIN" prompt "$SID" "hi" --wait > /dev/null
tail -1 "$TMP/argv-setup.log" | grep -q -- '--permission-mode' && fail "답하기 전에 띄운 세션은 그대로 (모드 없음): $(tail -1 "$TMP/argv-setup.log")"
printf "$KO"'[claude]\ndefault_permission_mode = "plan"\n' > "$PORCHR_CONFIG"
R="$("$BIN" setup < /dev/null)"; grep -q "새 세션: plan (설정 파일)" <<<"$R" || fail "설정 파일이 답보다 먼저다: $R"
SID_C="$("$BIN" new --cwd "$SANDBOX")"; "$BIN" prompt "$SID_C" "hi" --wait > /dev/null
tail -1 "$TMP/argv-setup.log" | grep -q -- '"--permission-mode", "plan"' || fail "설정 파일이 답보다 먼저다 (띄울 때)"
SID_S="$("$BIN" new --cwd "$SANDBOX" --permission-mode acceptEdits)"; "$BIN" prompt "$SID_S" "hi" --wait > /dev/null
tail -1 "$TMP/argv-setup.log" | grep -q -- '"--permission-mode", "acceptEdits"' || fail "세션 옵션이 가장 먼저다"
printf "$KO" > "$PORCHR_CONFIG"
"$BIN" setup --permission-mode manual > /dev/null
# 조작 플러그인 답 (setup.keymap.set): 이름만 남기고, 권한 모드 답과 서로 지우지 않는다
"$BIN" setup --keymap " porchr-nvim" > /dev/null 2>&1 && fail "앞뒤 공백이 있는 조작 플러그인 이름은 받지 않는다"
R="$("$BIN" setup --keymap porchr-code.keymap)" || fail "setup --keymap"
[ "$R" = "조작 플러그인 (처음 실행 답): porchr-code.keymap" ] || fail "setup --keymap은 남긴 답을 보인다: $R"
R="$("$BIN" setup --permission-mode auto)"; grep -q "1\. manual" <<<"$R" && ! grep -q "조작 플러그인" <<<"$R" || fail "setup --permission-mode는 권한 모드 답만 보인다: $R"
R="$("$BIN" setup < /dev/null)"; grep -q "조작 플러그인 (처음 실행 답): porchr-code.keymap" <<<"$R" || fail "setup은 조작 플러그인 답도 보인다: $R"
python3 -I - "$TMP/state/setup.json" <<'PY' || fail "두 답이 setup.json에 같이: $(cat "$TMP/state/setup.json")"
import json, sys
f = json.load(open(sys.argv[1]))
assert f["agents"]["claude"]["permissionMode"] == "auto" and f["keymap"]["name"] == "porchr-code.keymap", f
PY
"$BIN" setup --permission-mode manual > /dev/null
"$BIN" stop > /dev/null
"$BIN" prompt "$SID_EARLY" "again" --wait > /dev/null
tail -1 "$TMP/argv-setup.log" | grep -q -- '"--resume"' || fail "이어가기여야 한다"
tail -1 "$TMP/argv-setup.log" | grep -q -- '"--permission-mode", "bypassPermissions"' || fail "처음 띄울 때 정한 모드가 세션에 남는다 (답을 바꿔도): $(tail -1 "$TMP/argv-setup.log")"
rm "$TMP/state/setup.json"
"$BIN" rm "$SID_EARLY" > /dev/null; "$BIN" rm "$SID_C" > /dev/null; "$BIN" rm "$SID_S" > /dev/null
pass "처음 실행 답: porchr setup, 세션 옵션 > 설정 파일 > 답 > 없음, 모드는 처음 띄울 때 정하고 남긴다, 출처는 agent_launch에, 조작 플러그인 답(setup --keymap)"

# "이번 세션 동안 허용" (allow_session): 권한 요청의 답 목록에 있고, 고르면 claude에 updatedPermissions로 간다
"$BIN" stop > /dev/null
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/permission_stdio.jsonl" PORCHR_FAKE_DELAY=0.002
SID5="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$SID5" "target.txt를 바꿔줘" --wait > "$TMP/perm3.txt" &
P=$!
wait_state "$SID5" awaiting_permission || fail "awaiting_permission이 되어야 한다"
grep -q "허용 / 이번 세션 동안 편집은 묻지 않기 / 거절" "$TMP/perm3.txt" || fail "권한 요청에 답 세 가지가 보여야 한다: $(cat "$TMP/perm3.txt")"
answer allow "$SID5" --for-session || fail "allow --for-session이 성공해야 한다"
wait "$P"
grep -q '"updatedPermissions":\[{"destination":"session"' "$TMP/state/sessions/$SID5/raw.jsonl" || grep -q '"updatedPermissions":\[{' "$TMP/state/sessions/$SID5/raw.jsonl" || fail "claude에 updatedPermissions를 보내야 한다"
grep -q '"optionId":"allow_session"' "$TMP/state/sessions/$SID5/events.jsonl" || fail "고른 답이 이벤트에 남아야 한다"
pass "이번 세션 동안 허용 → updatedPermissions로 전달"

# 질문 (AskUserQuestion → elicitation_request): 아무 클라이언트나 답하고, claude에 answers로 간다
"$BIN" stop > /dev/null
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/ask_user_question.jsonl"
SID6="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$SID6" "좋아하는 색을 물어봐" --wait > "$TMP/ask.txt" &
P=$!
wait_state "$SID6" awaiting_permission || fail "질문을 기다리는 동안 awaiting_permission이어야 한다"
LS="$("$BIN" ls)"; grep "$SID6" <<<"$LS" | grep -q "질문대기=1" || fail "ls에 기다리는 질문이 보여야 한다: $LS"
grep "$SID6" <<<"$LS" | grep -q '"좋아하는 색을 물어봐"' || fail "ls에 세션 이름(CLI 제목: 가짜 claude는 첫 줄, 질문을 기다리는 동안에도)이 보여야 한다: $LS"
"$BIN" allow "$SID6" > /dev/null 2>&1 && fail "질문은 allow로 답하지 않는다"
"$BIN" answer "$SID6" 빨강 파랑 > /dev/null 2>&1 && fail "질문보다 답이 많으면 거절해야 한다"
answer answer "$SID6" 빨강 || fail "answer가 성공해야 한다"
wait "$P"
grep -q "\[질문\] q1: 좋아하는 색은 무엇인가요? (빨강 / 파랑)" "$TMP/ask.txt" || fail "질문이 보여야 한다: $(cat "$TMP/ask.txt")"
grep -q "\[답\] accept (porchr-cli) q1=빨강" "$TMP/ask.txt" || fail "답이 이벤트로 보여야 한다: $(cat "$TMP/ask.txt")"
grep -q '"answers":{"좋아하는 색은 무엇인가요?":"빨강"}' "$TMP/state/sessions/$SID6/raw.jsonl" || fail "claude에 answers를 보내야 한다"
grep -q "^빨강" "$TMP/ask.txt" || fail "claude가 답을 받고 이어 가야 한다: $(cat "$TMP/ask.txt")"
pass "질문 → awaiting_permission, 질문대기 → porchr answer → claude에 answers로 전달"

# 계획 승인 (ExitPlanMode): 답 셋, "승인하고 편집은 묻지 않기"는 setMode acceptEdits로 간다
"$BIN" stop > /dev/null
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/exit_plan_mode.jsonl"
SID7="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$SID7" "계획을 세워" --wait > "$TMP/plan.txt" &
P=$!
answer allow "$SID7" --for-session || fail "계획 승인이 성공해야 한다"
answer allow "$SID7" || fail "녹화의 Write 권한 요청에 답해야 한다"
wait "$P"
grep -q "\[권한 요청\] 계획 승인 (승인 (편집은 물어본다) / 승인하고 이번 세션 동안 편집은 묻지 않기 / 거절 (계획을 이어 간다))" "$TMP/plan.txt" || fail "계획 승인의 답 셋이 보여야 한다: $(cat "$TMP/plan.txt")"
grep -q '"updatedPermissions":\[{"destination":"session","mode":"acceptEdits","type":"setMode"}\]' "$TMP/state/sessions/$SID7/raw.jsonl" || fail "승인 답에 setMode acceptEdits를 실어야 한다"
grep -q "권한 모드 manual" "$TMP/plan.txt" || fail "승인 뒤 권한 모드가 바뀐 것이 상태로 보여야 한다 (Claude Code의 default는 manual로): $(cat "$TMP/plan.txt")"
pass "계획 승인 → 답 셋, 편집은 묻지 않기 = setMode acceptEdits, 권한 모드 변화가 상태로"

# 색인: 파일이 생기고, 코어가 돌 때는 reindex를 거절하고, 끄면 다시 만든다
[ -s "$TMP/state/index.sqlite" ] || fail "색인 파일이 있어야 한다"
"$BIN" reindex > /dev/null 2>&1 && fail "코어가 돌 때는 reindex를 거절해야 한다"
"$BIN" stop > /dev/null
rm -f "$TMP/state/index.sqlite"*
"$BIN" reindex | grep -q "세션 [0-9]*개" || fail "reindex가 세션을 다시 넣어야 한다"
LS="$("$BIN" ls)"; grep -q "$SID5" <<<"$LS" || fail "색인을 지우고 다시 만들어도 세션이 그대로여야 한다"
"$BIN" events "$SID5" --after 3 > "$TMP/after3.jsonl"
head -1 "$TMP/after3.jsonl" | grep -q '"seq":4' || fail "색인을 다시 만든 뒤에도 --after가 맞아야 한다"
pass "색인: 파일 생성, 코어가 돌 때 reindex 거절, 지우고 다시 만들어도 세션·이어받기 그대로"

# 프로토타입 형식(format 없음) 세션은 건너뛰고 폴더는 그대로 둔다
"$BIN" stop > /dev/null
mkdir -p "$TMP/state/sessions/p0-old"
printf '{"session_id":"p0-old","agent":"claude","cwd":"/","created_ts":0,"started":true}' > "$TMP/state/sessions/p0-old/session.json"
LS="$("$BIN" ls)"; grep -q "p0-old" <<<"$LS" && fail "프로토타입 형식 세션은 목록에 없어야 한다"
[ -f "$TMP/state/sessions/p0-old/session.json" ] || fail "프로토타입 폴더는 그대로 둬야 한다"
grep -q "옛 프로토타입 형식 세션 1개는 건너뛴다" "$TMP/state/logs/core.log" || fail "건너뛴 것을 로그에 남겨야 한다"
pass "프로토타입 형식 세션은 건너뛰고 폴더는 그대로"

# 세션 지우기 (session.delete): 도는 에이전트를 멈추고, 목록·색인에서 빼고, 세션 폴더를 휴지통으로. 모든 연결에 sessions.removed
"$BIN" stop > /dev/null
rm -rf "$TMP/state/sessions/p0-old"
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/permission_stdio.jsonl" PORCHR_FAKE_DELAY=0.002
SID8="$("$BIN" new --cwd "$SANDBOX")"
SID9="$("$BIN" new --cwd "$SANDBOX")"
index_rows() {
  python3 -I -c 'import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); q="select (select count(*) from checkpoints where session_id=?)+(select count(*) from sessions where session_id=?)"; print(c.execute(q,(sys.argv[2],sys.argv[2])).fetchone()[0])' "$TMP/state/index.sqlite" "$1"
}
# 다른 연결: 아무것도 구독하지 않아도 세션 목록 알림은 받는다
python3 -I - "$PORCHR_SOCKET" "$SID8" > "$TMP/removed.txt" <<'PY' &
import json, socket, sys
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.settimeout(15)
buf = b""
while True:
    chunk = s.recv(65536)
    if not chunk:
        sys.exit(1)
    buf += chunk
    while b"\n" in buf:
        line, buf = buf.split(b"\n", 1)
        m = json.loads(line)
        if m.get("method") == "sessions.removed":
            print(m["params"]["sessionId"], flush=True)
            if m["params"]["sessionId"] == sys.argv[2]:
                sys.exit(0)
PY
LISTEN=$!
sleep 0.3
"$BIN" prompt "$SID8" "target.txt를 바꿔줘" --wait > /dev/null 2>&1 &
P=$!
wait_state "$SID8" awaiting_permission || fail "지우기 전에 권한 대기여야 한다"
[ "$(index_rows "$SID8")" -gt 0 ] || fail "지우기 전에는 색인에 세션이 있어야 한다"
"$BIN" rm "${SID8:0:8}" > "$TMP/rm.txt" || fail "rm이 성공해야 한다 (id 앞 8글자)"
wait "$P" 2>/dev/null || true
wait "$LISTEN" || fail "다른 연결이 sessions.removed를 받아야 한다: $(cat "$TMP/removed.txt")"
grep -q "^지움: $SID8 → .*/state/trash/$SID8$" "$TMP/rm.txt" || fail "rm이 옮긴 곳을 알려야 한다: $(cat "$TMP/rm.txt")"
[ -d "$TMP/state/sessions/$SID8" ] && fail "세션 폴더가 남으면 안 된다"
[ -f "$TMP/state/trash/$SID8/events.jsonl" ] && [ -f "$TMP/state/trash/$SID8/deleted.json" ] || fail "휴지통에 세션 기록과 deleted.json이 있어야 한다"
grep -q "세션 $SID8: 에이전트 끝남" "$TMP/state/logs/core.log" || fail "도는 에이전트를 멈춰야 한다"
LS="$("$BIN" ls)"; grep -q "$SID8" <<<"$LS" && fail "ls에서 빠져야 한다: $LS"
grep -q "$SID9" <<<"$LS" || fail "다른 세션은 남아야 한다"
[ "$(index_rows "$SID8")" = 0 ] || fail "색인에서 지워야 한다"
"$BIN" rm "$SID8" > /dev/null 2>&1 && fail "지운 세션을 또 지우면 실패해야 한다"
"$BIN" rm "$SID9" nope-nope > /dev/null 2>&1 && fail "하나라도 못 지우면 실패로 끝나야 한다"
[ -d "$TMP/state/trash/$SID9" ] || fail "여러 개 중 지울 수 있는 것은 지운다 (돌지 않는 세션)"
"$BIN" stop > /dev/null
LS="$("$BIN" ls)"; grep -qE "$SID8|$SID9" <<<"$LS" && fail "코어를 다시 띄워도 지운 세션은 돌아오지 않는다"
[ -d "$TMP/state/sessions/$SID8" ] && fail "늦게 온 상태 변화가 옛 폴더를 다시 만들면 안 된다"
pass "세션 지우기: 도는 에이전트 멈춤, 휴지통으로, 목록·색인에서 뺌, sessions.removed, 재시작해도 안 돌아옴"

# 캔버스: 코어가 porchr MCP 서버를 붙여 띄우고(보드 도구 없이, 안내 글에 캔버스 자리), 에이전트가 자기 Write·Edit로 main 폴더
# `.porchr/canvas/` 아래 `.md`를 쓰면 도구 호출이 끝난 뒤 모든 연결에 canvas.written을 알린다. 캔버스 밖·`.md`가 아닌 것·실패한 도구는
# 알리지 않는다. porchr는 `.porchr/` 아래에 다른 파일(.gitignore)을 만들지 않는다. MCP 상태는 mcp_status로 고친다
"$BIN" stop > /dev/null
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl" PORCHR_FAKE_ARGV_LOG="$TMP/argv-board.log"
CANVAS="$SANDBOX/.porchr/canvas"
export PORCHR_FAKE_MCP_CALLS='[{"tool":"Write","input":{"file_path":"'"$CANVAS"'/plan/계획.md","content":"# 계획\n\n- 하나\n"}},{"tool":"Write","input":{"file_path":"'"$SANDBOX"'/notes.md","content":"캔버스 밖\n"}},{"tool":"Write","input":{"file_path":"'"$CANVAS"'/x.txt","content":"md가 아니다\n"}},{"tool":"Edit","input":{"file_path":"'"$CANVAS"'/plan/계획.md","old_string":"없는 글","new_string":"x"}},{"tool":"Edit","input":{"file_path":"'"$CANVAS"'/plan/계획.md","old_string":"- 하나","new_string":"- 하나\n- 둘"}}]'
SIDB="$("$BIN" new --cwd "$SANDBOX")"
# 다른 연결: 캔버스 알림을 받는다 (위 다섯 도구 호출 가운데 첫째·다섯째만)
python3 -I - "$PORCHR_SOCKET" "$SIDB" > "$TMP/canvas-notes.jsonl" <<'PY' &
import json, socket, sys
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.settimeout(20)
buf, got = b"", 0
while True:
    chunk = s.recv(65536)
    if not chunk:
        sys.exit(1)
    buf += chunk
    while b"\n" in buf:
        line, buf = buf.split(b"\n", 1)
        m = json.loads(line)
        if m.get("method") == "canvas.written" and m["params"]["sessionId"] == sys.argv[2]:
            print(json.dumps(m["params"], ensure_ascii=False), flush=True)
            got += 1
            if got == 2:
                sys.exit(0)
PY
LISTEN=$!
sleep 0.3
"$BIN" prompt "$SIDB" "캔버스 시험" --wait > "$TMP/board1.txt"
unset PORCHR_FAKE_MCP_CALLS
wait "$LISTEN" || fail "캔버스를 쓰면 canvas.written이 와야 한다: $(cat "$TMP/canvas-notes.jsonl")"
python3 -I - "$TMP/canvas-notes.jsonl" "$SIDB" "$SANDBOX" <<'PY' || fail "canvas.written (위 오류): $(cat "$TMP/canvas-notes.jsonl")"
import json, os, sys
notes = [json.loads(l) for l in open(sys.argv[1])]
assert [(n["toolCallId"], n["name"]) for n in notes] == [("toolu_fake_0_0", "plan/계획"), ("toolu_fake_0_4", "plan/계획")], ("캔버스 밖·md가 아닌 것·실패한 Edit는 알리지 않는다", notes)
n = notes[0]
assert n["sessionId"] == sys.argv[2], n
assert os.path.realpath(n["dir"]) == os.path.join(os.path.realpath(sys.argv[3]), ".porchr", "canvas"), n
assert n["path"] == os.path.join(n["dir"], "plan", "계획.md"), n
PY
grep -qx -- "- 둘" "$CANVAS/plan/계획.md" || fail "에이전트가 자기 Edit로 고쳤다: $(cat "$CANVAS/plan/계획.md")"
[ "$(find "$SANDBOX/.porchr" -type f | sort | tr '\n' ' ')" = "$CANVAS/plan/계획.md $CANVAS/x.txt " ] || fail "porchr는 .porchr/ 아래에 다른 파일을 만들지 않는다 (.gitignore도): $(find "$SANDBOX/.porchr" -type f)"
grep -q -- '"--mcp-config", "{\\"mcpServers\\":{\\"porchr\\":{\\"args\\":\[\\"mcp\\",\\"--session\\",\\"'"$SIDB"'\\",\\"--socket\\"' "$TMP/argv-board.log" || fail "porchr MCP 서버를 --mcp-config로 붙여야 한다: $(cat "$TMP/argv-board.log")"
grep -q -- '\\"--canvas\\",\\"[^\\]*/\.porchr/canvas\\"' "$TMP/argv-board.log" || fail "MCP 서버에 캔버스 폴더 (--canvas): $(cat "$TMP/argv-board.log")"
grep -q -- '"--allowedTools", "mcp__porchr__session_list,mcp__porchr__session_wait,mcp__porchr__session_read,mcp__porchr__ui_view,mcp__porchr__flow_handoff"' "$TMP/argv-board.log" || fail "묻지 않는 도구는 읽기만 하는 것(세션 목록·기다리기·대화 읽기·화면 읽기), 문이 켜져 있으면 main의 흐름 넘기기만 (보드 도구 없음, 캔버스는 사용자 권한 모드)"
grep -q -- 'board\|--add-dir' "$TMP/argv-board.log" && fail "보드 도구·--no-board가 없고, 같은 폴더의 main에는 --add-dir이 없다: $(cat "$TMP/argv-board.log")"
"$BIN" events "$SIDB" > "$TMP/board-events.jsonl"
python3 -I - "$TMP/board-events.jsonl" <<'PY' || fail "캔버스 agent_launch (위 오류)"
import json, sys
evs = [json.loads(l) for l in open(sys.argv[1])]
m = [e["payload"] for e in evs if e["kind"] == "agent_launch"][0]["mcpServers"][0]
ins = m["instructions"]
assert "porchr canvas:" in ins and "/.porchr/canvas" in ins and "board" not in ins.lower(), ins
assert [t["name"] for t in m["tools"]] == ["session_list", "session_spawn", "session_send", "session_wait", "session_read", "flow_handoff", "ui_view", "ui_open"], m["tools"]
upd = {e["payload"]["toolCallId"]: e["payload"].get("status") for e in evs if e["kind"] == "tool_call_update"}
assert upd.get("toolu_fake_0_3") == "failed" and upd.get("toolu_fake_0_4") == "completed", upd
PY
"$BIN" board "$SIDB" > /dev/null 2>&1 && fail "porchr board는 없다"
rpc() {
  python3 -I - "$PORCHR_SOCKET" "$1" "$2" <<'PY'
import json, socket, sys
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.settimeout(10)
s.sendall((json.dumps({"jsonrpc": "2.0", "id": 1, "method": sys.argv[2], "params": json.loads(sys.argv[3])}) + "\n").encode())
buf = b""
while True:
    buf += s.recv(65536)
    while b"\n" in buf:
        line, buf = buf.split(b"\n", 1)
        m = json.loads(line)
        if m.get("id") == 1:
            print(json.dumps(m.get("result", m.get("error")), ensure_ascii=False))
            sys.exit(0 if "result" in m else 1)
PY
}
rpc board.get "{\"sessionId\":\"$SIDB\"}" > /dev/null && fail "보드 RPC는 없다"
[ -f "$TMP/state/sessions/$SIDB/board.md" ] && fail "board.md를 만들지 않는다"
pass "캔버스: 보드 도구 없이 --canvas로 띄움, 자기 Write·Edit로 캔버스 폴더의 .md를 쓰면 canvas.written (밖·md 아님·실패는 아니다), .porchr에 다른 파일 없음, 보드 CLI·RPC 없음"
# MCP 상태: 띄운 뒤 mcp_status로 고친다 (가짜는 porchr를 connected로 답한다)
for _ in $(seq 1 60); do
  grep -q '"mcpServers":\[{"name":"porchr","status":"connected"}\]' <<<"$("$BIN" events "$SIDB")" && break
  sleep 0.1
done
grep -q '"mcpServers":\[{"name":"porchr","status":"connected"}\]' <<<"$("$BIN" events "$SIDB")" || fail "mcp_status 답으로 MCP 상태를 고쳐야 한다"
grep -q '"subtype":"mcp_status"' "$TMP/state/sessions/$SIDB/raw.jsonl" || fail "mcp_status를 물어야 한다"
pass "MCP 상태: 띄운 뒤 mcp_status로 고친다"
# effort: 띄울 때 get_settings, `/effort`의 턴이 끝나면 다시 묻는다. 그 밖의 턴에는 묻지 않는다
for _ in $(seq 1 60); do
  grep -q '"effort":{"level":"high"}' <<<"$("$BIN" events "$SIDB")" && break
  sleep 0.1
done
grep -q '"effort":{"level":"high"}' <<<"$("$BIN" events "$SIDB")" || fail "띄울 때 get_settings로 effort를 받아야 한다"
"$BIN" prompt "$SIDB" "/effort low" --wait > "$TMP/effort.txt"
for _ in $(seq 1 60); do
  grep -q '"effort":{"level":"low"}' <<<"$("$BIN" events "$SIDB")" && break
  sleep 0.1
done
grep -q '"effort":{"level":"low"}' <<<"$("$BIN" events "$SIDB")" || fail "/effort의 턴 뒤 effort를 다시 받아야 한다: $(cat "$TMP/effort.txt")"
[ "$(grep -c '"subtype":"get_settings"' "$TMP/state/sessions/$SIDB/raw.jsonl")" = 2 ] || fail "get_settings는 띄울 때와 /effort 뒤 턴 끝에서 (아직 다음 턴이 없으니 두 번): $(grep -c get_settings "$TMP/state/sessions/$SIDB/raw.jsonl")"
pass "effort: 띄울 때 get_settings, /effort 뒤 턴 끝에서 다시 묻는다"
"$BIN" rm "$SIDB" > /dev/null
[ -f "$CANVAS/plan/계획.md" ] || fail "세션을 지워도 캔버스는 남는다 (프로젝트 파일)"
pass "캔버스: 세션을 지워도 캔버스 파일은 프로젝트 폴더에 남는다"
rm -rf "$SANDBOX/.porchr" "$SANDBOX/notes.md"

# 캔버스 끄기 ([canvas] enabled = false): 캔버스 안내 글·--canvas 없이 띄운다 (세션 조율·흐름은 그대로). 코어를 다시 띄우지 않아도
# 다음에 띄울 때부터
"$BIN" stop > /dev/null
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl" PORCHR_FAKE_ARGV_LOG="$TMP/argv-board-off.log"
printf "$KO"'[canvas]\nenabled = false\n' > "$PORCHR_CONFIG"
SIDO="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$SIDO" "캔버스 끄기 시험" --wait > "$TMP/board-off.txt"
grep -q -- '--canvas' "$TMP/argv-board-off.log" && fail "캔버스를 끄면 MCP 서버에 --canvas가 없다: $(cat "$TMP/argv-board-off.log")"
grep -q -- '"--allowedTools", "mcp__porchr__session_list,mcp__porchr__session_wait,mcp__porchr__session_read,mcp__porchr__ui_view,mcp__porchr__flow_handoff"' "$TMP/argv-board-off.log" || fail "묻지 않는 도구는 그대로: $(cat "$TMP/argv-board-off.log")"
"$BIN" events "$SIDO" > "$TMP/board-off.jsonl"
python3 -I - "$TMP/board-off.jsonl" <<'PY' || fail "캔버스를 끈 agent_launch (위 오류)"
import json, sys
evs = [json.loads(l) for l in open(sys.argv[1])]
m = [e["payload"] for e in evs if e["kind"] == "agent_launch"][0]["mcpServers"][0]
assert m["instructions"].startswith("porchr sessions:") and "canvas" not in m["instructions"], m["instructions"]
assert [t["name"] for t in m["tools"]] == ["session_list", "session_spawn", "session_send", "session_wait", "session_read", "flow_handoff", "ui_view", "ui_open"], m["tools"]
PY
printf "$KO" > "$PORCHR_CONFIG"
pass "캔버스 끄기: [canvas] enabled = false면 캔버스 안내 글·--canvas 없이 띄운다 (세션 조율·흐름은 그대로)"

# 에이전트 입출력 그대로: porchr가 더한 것(agent_launch), [claude] pass_env, 표준 에러·작업 알림(agent_output),
# 서브에이전트 안쪽 출력(부모 표시), 그림 결과, 이유 없이 거절하면 보낸 글(sentMessage)
"$BIN" stop > /dev/null
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/subagent_image.jsonl" PORCHR_FAKE_ENV_LOG="$TMP/env-pass.log" PORCHR_FAKE_STDERR="가짜 경고: 무엇"
export ANTHROPIC_BASE_URL=http://proxy.example
printf "$KO"'[claude]\npass_env = ["ANTHROPIC_BASE_URL"]\n' > "$PORCHR_CONFIG"
SIDA="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$SIDA" "서브에이전트와 그림" --wait > "$TMP/io.txt"
"$BIN" events "$SIDA" > "$TMP/io.jsonl"
python3 -I - "$TMP/io.jsonl" <<'PY' || fail "agent_launch·agent_output·서브에이전트·그림 결과: $(head -c 3000 "$TMP/io.jsonl")"
import json, sys
evs = [json.loads(l) for l in open(sys.argv[1])]
kinds = [e["kind"] for e in evs]
launch = [e["payload"] for e in evs if e["kind"] == "agent_launch"]
assert len(launch) == 1, kinds
l = launch[0]
assert kinds.index("agent_launch") < kinds.index("user_message_chunk"), "띄울 때 남긴다"
groups = [g["group"] for g in l["args"]]
assert groups == ["run", "replay_user_messages", "allow_bypass", "prompt_suggestions", "mcp_config", "allowed_tools", "session"], groups
assert l["args"][2]["args"] == ["--allow-dangerously-skip-permissions"] and "origin" not in l["args"][2], ("늘 bypass를 고를 수만 있게", l["args"][2])
assert l["args"][1]["args"] == ["--replay-user-messages"], l["args"][1]
assert l["args"][0]["args"][:3] == ["-p", "--input-format", "stream-json"], l["args"][0]
assert not l["resume"]
for k in ["ANTHROPIC_API_KEY", "CLAUDECODE", "HERDR_PANE_ID", "ORCA_PANE_KEY", "TMUX", "TMUX_PANE"]:
    assert k in l["envRemoved"], (k, l["envRemoved"])
assert l["envPassed"] == ["ANTHROPIC_BASE_URL"], l["envPassed"]
m = l["mcpServers"][0]
assert m["name"] == "porchr" and m["instructions"].startswith("porchr sessions:") and "porchr canvas:" in m["instructions"], m
assert [t["name"] for t in m["tools"]] == ["session_list", "session_spawn", "session_send", "session_wait", "session_read", "flow_handoff", "ui_view", "ui_open"], "main에는 세션 조율 도구 다섯, 흐름 넘기기, 화면 도구 둘"
assert m["allowedTools"] == ["session_list", "session_wait", "session_read", "ui_view", "flow_handoff"], m["allowedTools"]
assert l["controlRequests"] == ["initialize", "mcp_status", "get_settings", "get_context_usage", "interrupt", "file_suggestions", "set_permission_mode", "generate_session_title", "rename_session", "export_conversation", "get_usage", "rewind_conversation", "set_model", "apply_flag_settings"], l["controlRequests"]
outs = [e["payload"] for e in evs if e["kind"] == "agent_output"]
assert any(o["kind"] == "stderr" and o["text"] == "가짜 경고: 무엇" for o in outs), outs
assert any(o["kind"] == "task_notification" for o in outs), outs
inner = [e["payload"]["name"] for e in evs if e["kind"] == "tool_call" and e["payload"].get("_meta", {}).get("porchr", {}).get("parentToolCallId")]
assert inner == ["Bash", "SubagentHandback"], inner
imgs = [c for e in evs if e["kind"] == "tool_call_update" for c in e["payload"].get("content", []) if c.get("content", {}).get("type") == "image"]
assert imgs and imgs[0]["content"]["mimeType"] == "image/png", imgs
PY
grep -q "fake-key" "$TMP/io.jsonl" && fail "환경 변수 값은 남기지 않는다"
[ "$(tail -1 "$TMP/env-pass.log")" = '["ANTHROPIC_BASE_URL"]' ] || fail "pass_env로 고른 이름만 넘어가야 한다: $(cat "$TMP/env-pass.log")"
grep -q "\[porchr가 claude에 더한 것\] .*환경 변수 뺌: .*ANTHROPIC_API_KEY.* · 넘김: ANTHROPIC_BASE_URL" "$TMP/io.txt" || fail "글 모드에도 porchr가 더한 것이 보인다: $(cat "$TMP/io.txt")"
grep -q "\[서브에이전트 도구\] " "$TMP/io.txt" || fail "글 모드: 서브에이전트 도구는 따로 보인다: $(cat "$TMP/io.txt")"
grep -q "\[에이전트 출력 stderr\] 가짜 경고: 무엇" "$TMP/io.txt" || fail "글 모드: 표준 에러가 보인다: $(cat "$TMP/io.txt")"
pass "porchr가 더한 것(agent_launch: 인자 갈래·뺀 이름·MCP 안내 글), pass_env, 표준 에러·작업 알림, 서브에이전트 부모 표시, 그림 결과"
"$BIN" stop > /dev/null
unset ANTHROPIC_BASE_URL PORCHR_FAKE_STDERR
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/permission_stdio.jsonl" PORCHR_FAKE_DELAY=0.002
SIDB="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$SIDB" "target.txt를 allowed로 바꿔줘" --wait > "$TMP/deny0.txt" &
P=$!
answer deny "$SIDB" || fail "이유 없는 deny가 성공해야 한다"
wait "$P"
grep -q '"behavior":"deny","message":"The user declined (porchr)"' "$TMP/state/sessions/$SIDB/raw.jsonl" || fail "이유가 없으면 porchr 기본 글을 보낸다"
"$BIN" events "$SIDB" | grep '"kind":"permission_resolved"' | grep -q '"sentMessage":"The user declined (porchr)"' || fail "보낸 글이 이벤트에 남아야 한다"
grep -q "\[권한\] deny (porchr-cli) .*→ 에이전트에 보낸 글: The user declined (porchr)" "$TMP/deny0.txt" || fail "보낸 글이 보여야 한다: $(cat "$TMP/deny0.txt")"
pass "이유 없이 거절하면 porchr 기본 글을 보내고 그 글이 permission_resolved.sentMessage로 보인다"
printf "$KO" > "$PORCHR_CONFIG"

# 세션을 넘는 검색. 위에서 만든 세션들: SID(바나나 두 턴), SIDA(서브에이전트·표준 에러)
# 결과가 여러 줄이면 `| grep -q`가 먼저 닫혀 porchr가 SIGPIPE로 끝나고 pipefail에 걸린다: 출력을 받아 두고 본다
search() { "$BIN" search "$@" 2>&1 || true; }
has() { grep -q -- "$1" <<<"$2"; }
R="$(search 바나나)"
has "^[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]  ${SID:0:8}:[0-9]*  *질문  *암호는 '바나나'야" "$R" || fail "결과 줄 (시각 id:seq 종류 앞뒤 글): $R"
has "  답  .*바나나" "$R" || fail "답도 찾는다: $R"
"$BIN" search 바나나 --kind user,agent --json > "$TMP/s1.jsonl"
python3 -I - "$TMP/s1.jsonl" "$SID" <<'PY' || fail "--json·--kind: $(cat "$TMP/s1.jsonl")"
import json, sys
hits = [json.loads(l) for l in open(sys.argv[1])]
# 턴 1 질문에 바나나, 턴 2 답에 바나나 (턴 2 질문 "암호가 뭐였지?"에는 없다)
assert [h["kind"] for h in hits] == ["agent", "user"] and all(h["sessionId"] == sys.argv[2] for h in hits), hits
assert hits[0]["seq"] > hits[1]["seq"], "최신 순"
assert hits[0]["cwd"].endswith("/sandbox") and hits[1]["title"].startswith("암호는"), hits
assert all(h["snippet"][m["start"]:m["end"]] == "바나나" for h in hits for m in h["matches"]), "칠할 자리는 글자 단위"
PY
pass "검색: 결과 줄·--json·--kind, 질문과 답, 최신 순"
has "암호" "$(search 암호 --kind user)" || fail "두 글자 말도 찾는다"
has "단어 하나로만" "$(search '"단어 하나로만"')" || fail "묶은 말 (띄어쓰기까지)"
has "단어 하나로만" "$(search "단어 하나로만")" || fail "셸 따옴표로 묶은 말도 한 말"
has "^찾은 것 없음$" "$(search "하나로만 단어")" || fail "셸 따옴표로 묶은 말은 차례까지 같아야 한다"
has "^찾은 것 없음$" "$(search 단어 없는말없는말)" || fail "띄어 쓴 말은 모두 든 것"
has "^찾은 것 없음$" "$(search 바나나 --cwd "$TMP/state")" || fail "--cwd 밖의 세션은 찾지 않는다"
R="$(cd "$SANDBOX" && search 바나나 --here)"; has "${SID:0:8}" "$R" || fail "--here: 지금 폴더 아래 세션: $R"
"$BIN" search 바나나 --kind 없는종류 > /dev/null 2>&1 && fail "모르는 종류는 오류로 끝난다"
R="$(search 바나나 --kind 없는종류)"; has "모르는 종류: 없는종류" "$R" || fail "모르는 종류는 오류: $R"
pass "검색: 두 글자, 묶은 말, AND, --cwd·--here 범위, 모르는 종류"
R="$(search "가짜 경고" --kind output)"; has "${SIDA:0:8}:[0-9]*  *출력  *가짜 경고: 무엇" "$R" || fail "표준 에러(agent_output)를 찾는다: $R"
INNER="$(python3 -I -c '
import json,sys
for e in map(json.loads, open(sys.argv[1])):
    p = e["payload"]
    if e["kind"] == "tool_call" and p.get("_meta", {}).get("porchr", {}).get("parentToolCallId"):
        print(p["title"].replace("\"", " ").split()[-1][:12]); break
' "$TMP/io.jsonl")"
[ -n "$INNER" ] || fail "서브에이전트 안쪽 도구가 없다"
R="$(search "$INNER" --session "${SIDA:0:8}" --kind tool --json)"; has '"parentToolCallId"' "$R" || fail "서브에이전트 안쪽 도구 제목 ($INNER): $R"
R="$(search "$INNER" --session "${SIDA:0:8}" --kind tool)"; has "↳도구" "$R" || fail "결과 줄에 ↳: $R"
pass "검색: 에이전트 출력, 서브에이전트 안쪽(↳)"
has "^찾은 것 없음$" "$(search "소켓 경로")" || fail "지운 세션은 찾지 않는다"
"$BIN" stop > /dev/null
rm -f "$TMP/state/index.sqlite"*
has "다시 만들었다" "$("$BIN" reindex)" || fail "reindex"
R="$(search 바나나 --kind user,agent)"; [ "$(grep -c "${SID:0:8}" <<<"$R")" = 2 ] || fail "reindex 뒤에도 찾는다: $R"
pass "검색: 지우면 빠지고, 색인 파일을 지워도 reindex로 다시 만든다"

# 저장 형식: 실행마다 머리줄, CLI 줄은 바이트 그대로, 입력 줄을 보낸 주체(by·client),
# 계정 정보는 라벨·색인에 없다, 하루 넘게 쓰지 않은 원본은 압축, [store] raw_keep_days, 더 새 형식의 세션은 건너뛴다.
# PORCHR_OLD_BIN(옛 판 porchr)이 있으면 옛 porchr로 쓰고 새 porchr로 이어간 세션도 본다
mtime_ago() { python3 -I -c 'import os,sys,time; t=time.time()-float(sys.argv[2])*86400; os.utime(sys.argv[1],(t,t))' "$1" "$2"; }
mtime_of() { python3 -I -c 'import os,sys; print(int(os.stat(sys.argv[1]).st_mtime))' "$1"; }
wait_for() { for _ in $(seq 100); do eval "$1" && return 0; sleep 0.1; done; return 1; }
"$BIN" stop > /dev/null   # 앞 장면의 search가 띄운 코어는 앞 녹화 환경이다 (가짜 claude는 코어의 환경을 물려받는다)
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl"
export PORCHR_FAKE_OUT_LOG="$TMP/fake-out.log" PORCHR_FAKE_ACCOUNT_EMAIL="fake-user@example.com"
VER="$("$BIN" --version | awk '{print $2}')"
SIDF="$("$BIN" new --cwd "$SANDBOX")"
D="$TMP/state/sessions/$SIDF"
"$BIN" prompt "$SIDF" "하나" --wait > /dev/null
"$BIN" stop > /dev/null
"$BIN" prompt "${SIDF:0:8}" "둘" --wait > /dev/null
"$BIN" stop > /dev/null
"$BIN" raw "${SIDF:0:8}" > "$TMP/raw-f.jsonl" || fail "porchr raw (코어 없이 파일을 읽는다)"
"$BIN" raw "../sessions/$SIDF" > /dev/null 2>&1 && fail "porchr raw는 경로 글자를 받지 않는다"
python3 -I - "$TMP/raw-f.jsonl" "$TMP/fake-out.log" "$VER" <<'PY' || fail "원본 형식 (위 오류)"
import json, sys
lines = open(sys.argv[1], encoding="utf-8").read().splitlines()
outs = open(sys.argv[2], encoding="utf-8").read().splitlines()
ver = sys.argv[3]
recs = [json.loads(l) for l in lines]
runs = [r for r in recs if r["dir"] == "run"]
assert recs[0]["dir"] == "run", f"첫 줄은 실행 머리줄: {lines[0][:120]}"
assert len(runs) == 2, f"실행 머리줄 둘 (처음 + 이어가기): {len(runs)}"
for r in runs:
    assert set(r) == {"ts", "dir", "format", "porchr", "adapter", "adapterVersion", "launchId"}, r
    assert (r["format"], r["porchr"], r["adapter"]) == (2, ver, "claude") and r["adapterVersion"], r
# CLI가 낸 줄은 바이트 그대로 (가짜는 ", "·": "로 띄어 쓴다. 읽었다가 다시 쓰면 띄어쓰기가 사라진다)
got = [l for l, r in zip(lines, recs) if r["dir"] == "out"]
assert len(got) == len(outs), f"out 줄 수: 저장 {len(got)}, 가짜가 쓴 것 {len(outs)}"
for l, o in zip(got, outs):
    assert l.endswith(',"msg":' + o + "}"), f"바이트가 다르다:\n저장 {l[:160]}\n원래 {o[:160]}"
ins = [r for r in recs if r["dir"] == "in"]
users = [r for r in ins if r["msg"].get("type") == "user"]
assert len(users) == 2 and all((r.get("by"), r.get("client")) == ("user", "porchr-cli") for r in users), users
own = [r for r in ins if r["msg"].get("request", {}).get("subtype") in ("initialize", "mcp_status", "get_settings")]
assert own and all(r.get("by") == "porchr" and "client" not in r for r in own), own
assert all(r.get("by") in ("user", "porchr") for r in ins), "입력 줄마다 by"
assert all("by" not in r and "client" not in r for r in recs if r["dir"] in ("out", "err")), "CLI가 낸 줄에는 by가 없다"
PY
pass "원본: 실행마다 머리줄(형식·porchr·어댑터 버전), CLI 줄은 바이트 그대로, 입력 줄은 by·client"
# grep -c로 다 읽는다 (agent_launch 줄이 커서 grep -q가 먼저 닫으면 앞 grep이 SIGPIPE로 끝나 pipefail이 실패로 본다)
[ "$(grep '"kind":"agent_launch"' <<<"$("$BIN" events "$SIDF")" | grep -c "\"porchrVersion\":\"$VER\"")" -ge 1 ] || fail "agent_launch에 porchr 버전"
grep -q "fake-user@example.com" "$TMP/raw-f.jsonl" || fail "원본에는 계정 이메일이 그대로 있다 (원본 안은 손대지 않는다)"
grep '"dir":"run"' "$TMP/raw-f.jsonl" | grep -q "fake-user" && fail "실행 머리줄에 계정 정보"
LEAK="$(grep -rla "fake-user@example.com" "$TMP/state" | grep -v '/raw\.' || true)"
[ -z "$LEAK" ] || fail "계정 이메일을 원본 밖(라벨·이벤트·색인·로그)에 베꼈다: $LEAK"
pass "agent_launch에 porchr 버전, 계정 이메일은 원본 안에만"

# 압축: 하루 넘게 쓰지 않은 원본은 코어가 뜰 때 zstd 조각으로. 풀면 바이트가 같고, 시각은 마지막으로 쓴 때
"$BIN" stop > /dev/null   # 위 events가 띄운 코어의 뜰 때 정리는 이미 지났다
cp "$D/raw.jsonl" "$TMP/raw-before.jsonl"
mtime_ago "$D/raw.jsonl" 2
WROTE="$(mtime_of "$D/raw.jsonl")"
"$BIN" ls > /dev/null
wait_for '[ -f "$D/raw.0001.jsonl.zst" ] && [ ! -e "$D/raw.0001.jsonl" ]' || fail "하루 넘게 쓰지 않은 원본은 압축한다: $(ls "$D")"
[ -e "$D/raw.jsonl" ] && fail "압축한 원본은 지운다: $(ls "$D")"
ls "$D" | grep -q 'tmp' && fail "임시 파일이 남았다: $(ls "$D")"
cmp -s <(zstdcat -q "$D/raw.0001.jsonl.zst") "$TMP/raw-before.jsonl" || fail "압축을 풀면 바이트가 같다"
[ "$(mtime_of "$D/raw.0001.jsonl.zst")" = "$WROTE" ] || fail "압축 조각의 시각은 원본을 마지막으로 쓴 때"
"$BIN" raw "$SIDF" | cmp -s - "$TMP/raw-f.jsonl" || fail "porchr raw는 압축 조각도 읽는다"
"$BIN" prompt "$SIDF" "셋" --wait > /dev/null
head -1 "$D/raw.jsonl" | grep -q '"dir":"run"' || fail "다시 쓰면 새 조각이고 실행 머리줄로 시작한다"
"$BIN" stop > /dev/null
"$BIN" raw "$SIDF" > "$TMP/raw-f2.jsonl"
head -n "$(wc -l < "$TMP/raw-f.jsonl")" "$TMP/raw-f2.jsonl" | cmp -s - "$TMP/raw-f.jsonl" || fail "porchr raw는 앞 조각부터"
[ "$(grep -c '"dir":"run"' "$TMP/raw-f2.jsonl")" = 3 ] || fail "실행 머리줄 셋"
pass "원본 압축: 하루 넘게 쓰지 않으면 raw.0001.jsonl.zst, 풀면 같다, 다시 쓰면 새 조각, porchr raw는 차례로"

# [store] raw_keep_days: 마지막으로 쓴 지 N일이 지난 압축 조각만 지운다. 지금 쓰는 조각·events·session.json은 그대로
mtime_ago "$D/raw.0001.jsonl.zst" 3
"$BIN" ls > /dev/null
sleep 1
[ -f "$D/raw.0001.jsonl.zst" ] || fail "raw_keep_days가 없으면 지우지 않는다 (기본)"
"$BIN" stop > /dev/null
printf "$KO"'[store]\nraw_keep_days = 2\n' > "$PORCHR_CONFIG"
"$BIN" ls > /dev/null
wait_for '[ ! -e "$D/raw.0001.jsonl.zst" ]' || fail "raw_keep_days = 2: 사흘 전 조각을 지운다"
[ -f "$D/raw.jsonl" ] && [ -f "$D/events.jsonl" ] && [ -f "$D/session.json" ] || fail "지금 조각·events·session.json은 그대로: $(ls "$D")"
grep -q "raw_keep_days" "$TMP/state/logs/core.log" || fail "지운 것을 로그에 남긴다"
"$BIN" stop > /dev/null
printf "$KO" > "$PORCHR_CONFIG"
pass "raw_keep_days: 기본은 지우지 않고, 고르면 N일 지난 압축 조각만"

# 더 새 porchr가 쓴 세션(모르는 형식)은 건너뛰고 알린다 (L6)
mkdir -p "$TMP/state/sessions/future-1"
# 모양도 바뀌었다 (지금 칸을 지웠다): 그래도 "더 새 형식"으로 알린다
printf '{"format":99,"id":"future-1","agentName":"claude"}' > "$TMP/state/sessions/future-1/session.json"
LS="$("$BIN" ls)"; grep -q "future-1" <<<"$LS" && fail "모르는 형식 세션은 목록에 없다"
grep -q "future-1.*더 새 porchr" "$TMP/state/logs/core.log" || fail "모르는 형식을 건너뛴 것을 로그에: $(tail -3 "$TMP/state/logs/core.log")"
"$BIN" stop > /dev/null
pass "모르는 형식(더 새 porchr)의 세션은 건너뛰고 알린다"

# CLI의 이상한 줄: UTF-8이 아닌 줄에도 읽기를 멈추지 않고, 빈 줄·CRLF의 \r까지 원본에 남는다
unset PORCHR_FAKE_OUT_LOG
export PORCHR_FAKE_ODD_LINES=1
SIDO="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$SIDO" "하나" --wait > "$TMP/odd.txt" || fail "UTF-8이 아닌 줄 뒤에도 턴이 끝난다"
grep -q "^ok" "$TMP/odd.txt" || fail "이상한 줄 뒤의 답도 온다: $(cat "$TMP/odd.txt")"
"$BIN" stop > /dev/null
unset PORCHR_FAKE_ODD_LINES
"$BIN" raw "$SIDO" > "$TMP/raw-o.jsonl"
python3 -I - "$TMP/raw-o.jsonl" <<'PY' || fail "이상한 줄의 원본 (위 오류)"
import json, sys
lines = open(sys.argv[1], "rb").read().split(b"\n")[:-1]
recs = [json.loads(l) for l in lines]
outs = [r["msg"] for r in recs if r["dir"] == "out"]
assert {"_raw": "\ufffd\ufffd broken", "_rawHex": "fffe2062726f6b656e"} in outs, outs[:3]
assert {"_raw": ""} in outs, "빈 줄도 원본에"
assert any(l.endswith(b'"msg":{"type":"x_crlf"}\r}') for l in lines), "CRLF의 \\r까지 그대로"
errs = [r["msg"] for r in recs if r["dir"] == "err"]
assert {"_raw": "\ufffd", "_rawHex": "c3"} in errs, errs
PY
pass "CLI의 UTF-8 아닌 줄·빈 줄·CRLF: 멈추지 않고 원본에 (UTF-8이 아니면 고친 글과 16진 바이트)"

# 글 언어: lang이 없으면 로케일이 ko여도 영어. 고친 lang은 코어를 다시 띄우지 않아도 따른다
"$BIN" stop > /dev/null
: > "$PORCHR_CONFIG"
LANG=ko_KR.UTF-8 LC_ALL=ko_KR.UTF-8 "$BIN" --help > "$TMP/help-en.txt"
grep -q "^porchr: run coding agent CLIs separately from their UI" "$TMP/help-en.txt" || fail "lang이 없으면 영어 도움말 (로케일이 ko여도): $(head -3 "$TMP/help-en.txt")"
SIDE="$(LANG=ko_KR.UTF-8 LC_ALL=ko_KR.UTF-8 "$BIN" new --cwd "$SANDBOX")"
R="$(rpc session.cancel '{"sessionId":"zzzzzzzz"}' || true)"
grep -q "no such session: zzzzzzzz" <<<"$R" || fail "lang이 없으면 코어 글도 영어 (코어를 띄운 곳의 로케일이 ko여도): $R"
printf "$KO" > "$PORCHR_CONFIG"
for _ in $(seq 1 40); do rpc session.cancel '{"sessionId":"zzzzzzzz"}' | grep -q "세션이 없다" && break; sleep 0.1; done
R="$(rpc session.cancel '{"sessionId":"zzzzzzzz"}' || true)"
grep -q "세션이 없다: zzzzzzzz" <<<"$R" || fail "고친 lang은 코어를 다시 띄우지 않아도 따른다: $R"
grep -q "^porchr: 코딩 에이전트 CLI를 UI와 떼어 부린다" <<<"$("$BIN" --help)" || fail "lang = ko면 한국어 도움말"
"$BIN" stop > /dev/null
pass "글 언어: lang이 없으면 로케일이 ko여도 영어 (CLI·코어), 고친 lang은 코어를 다시 띄우지 않아도 따른다"

if [ -n "${PORCHR_OLD_BIN:-}" ]; then
  SIDM="$("$PORCHR_OLD_BIN" new --cwd "$SANDBOX")"
  "$PORCHR_OLD_BIN" prompt "$SIDM" "옛 porchr" --wait > /dev/null
  "$PORCHR_OLD_BIN" stop > /dev/null
  "$BIN" prompt "$SIDM" "새 porchr" --wait > /dev/null
  "$BIN" stop > /dev/null
  "$BIN" raw "$SIDM" > "$TMP/raw-m.jsonl"
  python3 -I - "$TMP/raw-m.jsonl" <<'PY' || fail "섞인 세션 (위 오류)"
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1], encoding="utf-8")]
first = next(i for i, r in enumerate(recs) if r["dir"] == "run")
assert first > 0, "옛 porchr가 쓴 줄(머리줄 없음)이 먼저"
assert all("by" not in r for r in recs[:first]), "옛 줄에는 by가 없다"
assert any(r["dir"] == "in" and r.get("by") == "user" for r in recs[first:]), "새 줄에는 by"
PY
  "$PORCHR_OLD_BIN" events "$SIDM" > "$TMP/ev-m.jsonl"
  [ "$(grep -c '"kind":"turn_ended"' "$TMP/ev-m.jsonl")" = 2 ] || fail "옛 porchr도 새 porchr가 쓴 이벤트를 읽는다"
  [ "$(grep -c '"kind":"agent_launch"' "$TMP/ev-m.jsonl")" = 2 ] || fail "옛 porchr도 porchrVersion이 든 agent_launch를 읽는다"
  "$PORCHR_OLD_BIN" stop > /dev/null
  pass "섞인 세션: 옛 porchr 줄(형식 1) 뒤에 실행 머리줄, 옛 porchr도 새 이벤트를 읽는다"
else
  echo "  --  섞인 세션은 건너뜀 (PORCHR_OLD_BIN이 없다)"
fi
unset PORCHR_FAKE_OUT_LOG PORCHR_FAKE_ACCOUNT_EMAIL

# /clear 새 세션: 가짜 claude가 /clear에 진짜처럼 같은 프로세스에서 새 대화 id를 연다 → 코어가 그 턴 끝에서 같은 폴더의
# 새 세션(id = 새 대화 id)으로 가른다. 도는 프로세스가 넘어가고(다시 띄우지 않는다), MCP 요청은 새 세션으로, 캔버스 알림도 새 세션으로,
# 다시 띄우면 세션마다 자기 대화를 잇는다
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl" PORCHR_FAKE_ARGV_LOG="$TMP/argv-clear.log"
export PORCHR_FAKE_MCP_CALLS_AFTER_CLEAR='[{"name":"session_list","arguments":{}},{"tool":"Write","input":{"file_path":"'"$SANDBOX"'/.porchr/canvas/clear 뒤.md","content":"clear 뒤에 쓴 캔버스\n"}}]'
SIDC="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$SIDC" "암호는 '바나나'야. 'ok'라고만 답해." --wait > /dev/null
"$BIN" prompt "$SIDC" "/clear" --wait > "$TMP/clear.txt"
NEWC="$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["clearedTo"][0])' "$TMP/state/sessions/$SIDC/session.json")" || fail "앞 세션 session.json에 clearedTo가 없다"
[ "$NEWC" != "$SIDC" ] || fail "새 세션은 다른 id다"
python3 -I - "$TMP/state/sessions/$NEWC/session.json" "$SIDC" "$SANDBOX" <<'PY' || fail "새 세션 session.json (위 오류)"
import json, os, sys
m = json.load(open(sys.argv[1]))
assert m["clearedFrom"] == sys.argv[2] and m["agentSessionId"] == m["sessionId"] and m["started"] is True, m
assert os.path.realpath(m["cwd"]) == os.path.realpath(sys.argv[3]), m
assert "title" not in m, "제목은 새 세션의 첫 글"
PY
grep -q '"session_id": *"'"$NEWC"'"' "$TMP/state/sessions/$SIDC/raw.jsonl" || fail "/clear 턴(새 id의 init·result)은 앞 세션 원본에"
head -1 "$TMP/state/sessions/$NEWC/raw.jsonl" | grep -q '"dir":"run".*"clearedFrom":"'"$SIDC"'"' || fail "새 세션 원본은 넘어온 실행의 머리줄부터: $(head -1 "$TMP/state/sessions/$NEWC/raw.jsonl")"
"$BIN" events "$SIDC" > "$TMP/ev-clear-a.jsonl"
"$BIN" events "$NEWC" > "$TMP/ev-clear-b.jsonl"
# 앞 세션 끝(마지막 턴 끝 뒤)에 이어짐. 그 뒤에는 상태 신호와 세션 이름(제목 답은 언제 와도 된다)만
python3 -I - "$TMP/ev-clear-a.jsonl" "$NEWC" <<'PY' || fail "앞 세션 끝에 이어짐: $(tail -3 "$TMP/ev-clear-a.jsonl")"
import json, sys
evs = [json.loads(l) for l in open(sys.argv[1])]
k = [e["kind"] for e in evs]
i = max(j for j, x in enumerate(k) if x == "session_cleared")
c = evs[i]["payload"]
assert (c["clearedTo"], c["trigger"]) == (sys.argv[2], "clear"), c
assert i > max(j for j, x in enumerate(k) if x == "turn_ended"), k
assert set(k[i + 1:]) <= {"session_state", "session_renamed"}, k[i:]
PY
head -1 "$TMP/ev-clear-b.jsonl" | grep -q '"kind":"session_cleared".*"clearedFrom":"'"$SIDC"'"' || fail "새 세션 맨 앞에 이어짐: $(head -3 "$TMP/ev-clear-b.jsonl")"
grep -q '"kind":"agent_launch".*"clearedFrom":"'"$SIDC"'"' "$TMP/ev-clear-b.jsonl" || fail "새 세션에도 넘어온 프로세스의 실행 기록"
grep -q "$NEWC" <<<"$("$BIN" ls)" || fail "porchr ls에 새 세션"
python3 -I - "$PORCHR_SOCKET" "$NEWC" > "$TMP/canvas-clear.jsonl" <<'PY' &
import json, socket, sys
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.settimeout(20)
buf = b""
while True:
    chunk = s.recv(65536)
    if not chunk:
        sys.exit(1)
    buf += chunk
    while b"\n" in buf:
        line, buf = buf.split(b"\n", 1)
        m = json.loads(line)
        if m.get("method") == "canvas.written":
            print(json.dumps(m["params"], ensure_ascii=False), flush=True)
            sys.exit(0 if m["params"]["sessionId"] == sys.argv[2] else 1)
PY
LISTEN=$!
sleep 0.3
"$BIN" prompt "$NEWC" "암호가 뭐였지? 단어 하나로만 답해." --wait > "$TMP/clear2.txt"
wait "$LISTEN" || fail "clear 뒤 캔버스 알림은 프로세스가 지금 붙은 새 세션으로: $(cat "$TMP/canvas-clear.jsonl")"
grep -q '"name": "clear 뒤"' "$TMP/canvas-clear.jsonl" || fail "캔버스 이름: $(cat "$TMP/canvas-clear.jsonl")"
rm -rf "$SANDBOX/.porchr"
[ "$(wc -l < "$TMP/argv-clear.log" | tr -d ' ')" = 1 ] || fail "새 세션은 넘어온 프로세스로 (다시 띄우지 않는다): $(cat "$TMP/argv-clear.log")"
grep -q -- '\\"--launch\\"' "$TMP/argv-clear.log" || fail "porchr MCP 서버에 실행 id를 넘긴다"
grep -q "This session: $NEWC\." <<<"$("$BIN" events "$NEWC")" || fail "MCP 요청(--session 앞 세션)은 프로세스가 지금 붙은 새 세션으로: $("$BIN" events "$NEWC" | grep -o 'porchr sessions ([^"]*' | head -3)"
grep -q '"by":"user"' "$TMP/state/sessions/$NEWC/raw.jsonl" || fail "새 세션에 보낸 질문은 새 세션 원본에"
pass "/clear: 그 턴 끝에서 같은 폴더의 새 세션(id = 새 대화 id)으로 가른다, 프로세스·MCP 요청·캔버스 알림이 넘어간다, 앞뒤 이어짐 이벤트"
"$BIN" stop > /dev/null
"$BIN" prompt "$SIDC" "앞 대화로" --wait > /dev/null
"$BIN" prompt "$NEWC" "새 대화로" --wait > /dev/null
sed -n 2p "$TMP/argv-clear.log" | grep -q -- '"--resume", "'"$SIDC"'"' || fail "앞 세션은 앞 대화를 잇는다: $(sed -n 2p "$TMP/argv-clear.log")"
sed -n 3p "$TMP/argv-clear.log" | grep -q -- '"--resume", "'"$NEWC"'"' || fail "새 세션은 새 대화를 잇는다: $(sed -n 3p "$TMP/argv-clear.log")"
"$BIN" stop > /dev/null
unset PORCHR_FAKE_MCP_CALLS_AFTER_CLEAR
pass "/clear: 다시 띄우면 세션마다 자기 대화를 잇는다 (앞 세션이 /clear 앞으로 돌아가지 않는다)"

# main·sub 세션: 사용자가 main 아래 sub를 만든다. 규칙 셋(부모가 있다 · 부모가 sub가 아니다 ·
# 폴더가 부모 폴더이거나 그 아래), sub는 부모의 권한 모드를 이어받고 다른 모드로 만들 수 없다, 코어를 다시 띄워도 그대로,
# sub에서 /clear로 갈린 새 세션도 같은 main의 sub, main 지우기는 같이(기본) / main만(sub는 main으로 올린다)
export PORCHR_FAKE_ARGV_LOG="$TMP/argv-sub.log"
meta_of() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1])).get(sys.argv[2], ""))' "$TMP/state/sessions/$1/session.json" "$2"; }
mkdir -p "$SANDBOX/sub/deeper" "$TMP/elsewhere"
MAIN="$("$BIN" new --cwd "$SANDBOX" --permission-mode plan)"
SUB1="$("$BIN" new --cwd "$SANDBOX" --parent "${MAIN:0:8}")" || fail "main 아래 sub를 만든다 (부모 id 앞 8글자)"
SUB2="$("$BIN" new --cwd "$SANDBOX/sub/deeper" --parent "$MAIN")" || fail "sub의 폴더는 부모 폴더 아래여도 된다"
[ "$(meta_of "$SUB1" parentSessionId)" = "$MAIN" ] || fail "session.json에 부모: $(cat "$TMP/state/sessions/$SUB1/session.json")"
[ -z "$(meta_of "$MAIN" parentSessionId)" ] || fail "main에는 부모가 없다"
[ "$(meta_of "$SUB2" permissionMode)" = plan ] || fail "sub는 부모의 권한 모드를 이어받는다: $(cat "$TMP/state/sessions/$SUB2/session.json")"
OUT="$("$BIN" new --cwd "$SANDBOX" --parent nope-nope 2>&1)" && fail "없는 부모는 거절한다"
grep -q "부모 세션" <<<"$OUT" || fail "없는 부모의 오류 글: $OUT"
OUT="$("$BIN" new --cwd "$SANDBOX" --parent "$SUB1" 2>&1)" && fail "sub 아래에는 sub를 만들 수 없다 (깊이 한 단계)"
grep -q "한 단계" <<<"$OUT" || fail "깊이의 오류 글: $OUT"
OUT="$("$BIN" new --cwd "$TMP/elsewhere" --parent "$MAIN" 2>&1)" && fail "부모 폴더 밖의 sub는 거절한다"
grep -q "부모 세션의 폴더" <<<"$OUT" || fail "폴더의 오류 글: $OUT"
OUT="$("$BIN" new --cwd "$SANDBOX" --parent "$MAIN" --permission-mode auto 2>&1)" && fail "sub는 부모와 다른 권한 모드로 만들 수 없다"
grep -q "부모 세션의 권한 모드" <<<"$OUT" || fail "권한 모드의 오류 글: $OUT"
python3 -I - "$(rpc session.list '{}')" "$MAIN" "$SUB1" "$SUB2" <<'PY' || fail "session.list의 parentSessionId (위 오류)"
import json, sys
by = {i["sessionId"]: i for i in json.loads(sys.argv[1])}
main, sub1, sub2 = sys.argv[2:5]
assert "parentSessionId" not in by[main], by[main]
assert by[sub1]["parentSessionId"] == main and by[sub2]["parentSessionId"] == main, (by[sub1], by[sub2])
PY
LS="$("$BIN" ls)"
grep "^$SUB1 " <<<"$LS" | grep -q "부모=${MAIN:0:8}" || fail "ls에 sub의 부모: $LS"
grep "^$MAIN " <<<"$LS" | grep -q "부모=" && fail "main 줄에는 부모가 없다: $LS"
"$BIN" stop > /dev/null
LS="$("$BIN" ls)"
grep "^$SUB2 " <<<"$LS" | grep -q "부모=${MAIN:0:8}" || fail "코어를 다시 띄워도 부모가 그대로: $LS"
pass "main·sub: main 아래 sub 만들기, 규칙 셋(없는 부모·sub 아래·폴더 밖)과 다른 권한 모드 거절, 부모 모드 이어받기, 다시 띄워도 그대로"

"$BIN" prompt "$SUB1" "암호는 '바나나'야. 'ok'라고만 답해." --wait > /dev/null
grep -q -- '"--permission-mode", "plan"' "$TMP/argv-sub.log" || fail "sub는 부모의 권한 모드로 뜬다: $(cat "$TMP/argv-sub.log")"
"$BIN" prompt "$SUB1" "/clear" --wait > /dev/null
SUB1C="$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["clearedTo"][0])' "$TMP/state/sessions/$SUB1/session.json")" || fail "sub에서 /clear: 새 세션이 없다"
[ "$(meta_of "$SUB1C" parentSessionId)" = "$MAIN" ] || fail "sub에서 /clear로 갈린 새 세션도 같은 main의 sub: $(cat "$TMP/state/sessions/$SUB1C/session.json")"
pass "main·sub: sub는 부모의 권한 모드로 뜬다, sub에서 /clear로 갈린 새 세션도 같은 main의 sub"

# 지우기 같이(기본): main과 그 sub 모두 휴지통으로, 결과에 같이 지운 sub
"$BIN" rm "$MAIN" > "$TMP/rm-main.txt" || fail "main 지우기: $(cat "$TMP/rm-main.txt")"
for s in "$MAIN" "$SUB1" "$SUB2" "$SUB1C"; do
  [ -d "$TMP/state/trash/$s" ] || fail "main을 지우면 sub도 같이 휴지통으로 ($s): $(cat "$TMP/rm-main.txt")"
  grep -q "$s" <<<"$("$BIN" ls)" && fail "지운 세션이 목록에 남았다 ($s)"
done
grep -q "^지움: $MAIN → " "$TMP/rm-main.txt" && grep -q "sub도 지움: $SUB2 → " "$TMP/rm-main.txt" || fail "rm이 같이 지운 sub를 알린다: $(cat "$TMP/rm-main.txt")"
# 지우기 main만: sub는 부모를 지워 main으로 올린다 (기록은 그대로)
MAIN2="$("$BIN" new --cwd "$SANDBOX")"
SUB3="$("$BIN" new --cwd "$SANDBOX/sub" --parent "$MAIN2")"
"$BIN" rm --keep-subs "$MAIN2" > "$TMP/rm-main2.txt" || fail "main만 지우기: $(cat "$TMP/rm-main2.txt")"
[ -d "$TMP/state/trash/$MAIN2" ] && [ -d "$TMP/state/sessions/$SUB3" ] || fail "main만 지우면 sub는 남는다"
[ -z "$(meta_of "$SUB3" parentSessionId)" ] || fail "남은 sub는 main으로 올라간다 (부모를 지운다): $(cat "$TMP/state/sessions/$SUB3/session.json")"
grep -q "main으로 올림: $SUB3" "$TMP/rm-main2.txt" || fail "rm이 main으로 올린 sub를 알린다: $(cat "$TMP/rm-main2.txt")"
grep "^$SUB3 " <<<"$("$BIN" ls)" | grep -q "부모=" && fail "올린 sub는 ls에서도 main이다"
# main과 그 sub를 같이 주어도 (sub는 main과 같이 지워졌다) 성공으로 끝난다
MAIN4="$("$BIN" new --cwd "$SANDBOX")"
SUB5="$("$BIN" new --cwd "$SANDBOX" --parent "$MAIN4")"
"$BIN" rm "$MAIN4" "${SUB5:0:8}" > "$TMP/rm-main4.txt" 2>&1 || fail "rm <main> <그 sub>는 성공: $(cat "$TMP/rm-main4.txt")"
grep -q "sub도 지움: $SUB5" "$TMP/rm-main4.txt" || fail "sub는 main과 같이 지웠다고 알린다: $(cat "$TMP/rm-main4.txt")"
# sub만 지우면 main은 그대로
MAIN3="$("$BIN" new --cwd "$SANDBOX")"
SUB4="$("$BIN" new --cwd "$SANDBOX" --parent "$MAIN3")"
"$BIN" rm "$SUB4" > /dev/null || fail "sub 지우기"
grep -q "^$MAIN3 " <<<"$("$BIN" ls)" || fail "sub를 지워도 main은 남는다"
"$BIN" stop > /dev/null
grep -qE "$MAIN2|$SUB4" <<<"$("$BIN" ls)" && fail "다시 띄워도 지운 세션은 돌아오지 않는다"
grep "^$SUB3 " <<<"$("$BIN" ls)" | grep -q "부모=" && fail "다시 띄워도 올린 sub는 main이다"
"$BIN" stop > /dev/null
pass "main·sub 지우기: 같이(기본) sub까지 휴지통으로 / main만(--keep-subs) sub는 main으로 올린다 / sub만 지우면 main은 그대로"

# 세션 우편함·조율 도구: 가짜 claude가 폴더마다 각본대로 porchr MCP 도구를 부른다.
# main이 session_spawn → sub가 한 턴 → session_wait가 sub의 마지막 글을 그대로 / 기다리지 않고 끝낸 main은 sub가 끝나면 그 글로
# 스스로 턴을 시작한다 / 도는 세션에 보낸 글은 그 턴 뒤에 / sub에는 session_spawn이 없다 / 같이 도는 sub 상한 / 받기 끔 /
# 같은 글 되풀이 / 우회 모드 세션은 잡아 두고 사용자가 허락하면 전한다 / 코어를 다시 띄워도 우편함의 글이 남는다
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl" PORCHR_FAKE_ARGV_LOG="$TMP/argv-mail.log"
export PORCHR_FAKE_SCRIPT_DIR="$TMP/script" PORCHR_FAKE_PROMPT_LOG="$TMP/prompts.log" PORCHR_FAKE_MCP_LOG="$TMP/mcp.log"
mkdir -p "$PORCHR_FAKE_SCRIPT_DIR"
script() { printf '%s' "$2" > "$PORCHR_FAKE_SCRIPT_DIR/$1.json"; }
turns_of() { "$BIN" events "$1" | grep -c '"kind":"turn_ended"' || true; }
# 세션 목록의 턴 (SessionInfo.turn): "연 것 보낸세션 끝까닭" (없는 칸은 -)
turn_of() { rpc session.list '{}' | python3 -I -c 'import json,sys; t=next(i for i in json.load(sys.stdin) if i["sessionId"]==sys.argv[1]).get("turn") or {}; print(t.get("opener","-"), t.get("fromSessionId","-"), t.get("stopReason","-"))' "$1"; }
prompts_of() { python3 -I -c 'import json,sys; [print(json.dumps(r["text"],ensure_ascii=False)) for r in map(json.loads,open(sys.argv[1])) if r["cwd"]==sys.argv[2]]' "$TMP/prompts.log" "$1"; }
mcp_of() { python3 -I -c 'import json,sys; [print(json.dumps(r,ensure_ascii=False)) for r in map(json.loads,open(sys.argv[1])) if r["cwd"]==sys.argv[2] and r.get("name")==sys.argv[3]]' "$TMP/mcp.log" "$1" "$2"; }
sub_in() { python3 -I - "$TMP/state/sessions" "$1" "$2" <<'PY'
import json, os, sys
for d in os.listdir(sys.argv[1]):
    p = os.path.join(sys.argv[1], d, "session.json")
    if os.path.exists(p):
        m = json.load(open(p))
        if m.get("parentSessionId") == sys.argv[2] and os.path.basename(m["cwd"]) == sys.argv[3]:
            print(m["sessionId"])
PY
}
mkdir -p "$SANDBOX/orch/a" "$SANDBOX/orch2/b" "$SANDBOX/orch3/c" "$SANDBOX/orch3/d" "$SANDBOX/orch4/e" "$SANDBOX/peer"
: > "$TMP/prompts.log"; : > "$TMP/mcp.log"

# ① 띄우고 기다리기: sub의 마지막 글이 그대로 돌아온다. 기다림이 받아 간 끝 보고는 main 우편함에 다시 넣지 않는다
script orch.0 '{"calls":[{"name":"session_spawn","arguments":{"message":"a를 맡아 줘: 답은 42","cwd":"a"}},{"name":"session_wait","arguments":{"session_ids":["$spawned"]}}],"reply":"main 끝"}'
script a.0 '{"sleep":0.4,"reply":"a 결과: 42\n두 줄째 그대로"}'
# 늘 고쳐 둘 캔버스 ([canvas] keep): main 안내 글에만 사용자 글 그대로
printf "$KO"'[canvas]\nkeep = [{ name = "결정", desc = "사용자와 정한 것" }, { name = "f-1/계획" }]\n' > "$PORCHR_CONFIG"
ORCH="$("$BIN" new --cwd "$SANDBOX/orch")"
"$BIN" prompt "$ORCH" "a에게 일을 맡겨" --wait > "$TMP/orch.txt"
SUBA="$(sub_in "$ORCH" a)"
[ -n "$SUBA" ] || fail "session_spawn이 main 아래 sub를 만든다: $(cat "$TMP/mcp.log")"
[ "$(meta_of "$SUBA" spawnedBy)" = "$ORCH" ] || fail "에이전트가 띄운 sub는 session.json에 spawnedBy: $(cat "$TMP/state/sessions/$SUBA/session.json")"
mcp_of orch session_spawn | grep -q '"isError": false' || fail "session_spawn 결과: $(mcp_of orch session_spawn)"
W="$(mcp_of orch session_wait)"
python3 -I -c 'import json,sys; r=json.loads(sys.argv[1]); assert not r["isError"] and "a 결과: 42\n두 줄째 그대로" in r["text"], r' "$W" || fail "session_wait가 sub의 마지막 글을 그대로 돌려준다: $W"
prompts_of a | head -1 | grep -q 'Not typed by the user' || fail "sub가 받은 첫 글에 porchr의 틀: $(prompts_of a)"
prompts_of a | head -1 | grep -q 'a를 맡아 줘: 답은 42' || fail "sub가 받은 첫 글에 main이 보낸 글 그대로: $(prompts_of a)"
grep '"dir":"in"' "$TMP/state/sessions/$SUBA/raw.jsonl" | grep '"type":"user"' | head -1 | grep -q '"by":"agent","fromSession":"'"$ORCH"'"' || fail "sub 원본의 입력 줄에 보낸 이 agent·보낸 세션: $(grep '"dir":"in"' "$TMP/state/sessions/$SUBA/raw.jsonl" | head -3)"
"$BIN" events "$SUBA" | grep '"kind":"session_message"' | grep -q '"fromSessionId":"'"$ORCH"'".*"text":"a를 맡아 줘: 답은 42"' || fail "sub 기록에 받은 글 이벤트: $("$BIN" events "$SUBA" | head -5)"
grep "^$SUBA " <<<"$("$BIN" ls)" | grep -q "부모=${ORCH:0:8}" || fail "띄운 sub는 ls에서 main 아래"
sleep 0.5
[ "$(turns_of "$ORCH")" = 1 ] || fail "기다림이 받아 간 끝 보고로 main이 턴을 또 시작하지 않는다: $(turns_of "$ORCH")"
[ ! -s "$TMP/state/sessions/$ORCH/inbox.jsonl" ] || fail "받아 간 끝 보고는 main 우편함에 남지 않는다: $(cat "$TMP/state/sessions/$ORCH/inbox.jsonl")"
grep -q '"tools": \[.*"session_spawn"' <<<"$(grep '"cwd": "orch"' "$TMP/mcp.log" | grep '"tools"')" || fail "main의 MCP 도구에 session_spawn"
grep '"cwd": "a"' "$TMP/mcp.log" | grep '"tools"' | grep -q session_spawn && fail "sub에는 session_spawn이 없다 (깊이 한 단계)"
grep '"cwd": "a"' "$TMP/mcp.log" | grep '"tools"' | grep -q '"session_wait"' || fail "sub에도 목록·보내기·기다리기는 있다"
"$BIN" events "$SUBA" | grep '"kind":"agent_launch"' | python3 -I -c '
import json, sys
l = json.loads(sys.stdin.readline())["payload"]
allowed = [a for g in l["args"] if g["group"] == "allowed_tools" for a in g["args"]][1]
assert "mcp__porchr__session_list" in allowed and "mcp__porchr__session_wait" in allowed, allowed
assert "session_send" not in allowed and "session_spawn" not in allowed, "띄우기·보내기는 사용자의 권한 모드가 정한다"
tools = [t["name"] for t in l["mcpServers"][0]["tools"]]
assert "session_spawn" not in tools and "session_send" in tools, tools
assert "session_send" in l["mcpServers"][0]["instructions"], "안내 글에 조율 부분"
' || fail "sub의 agent_launch: 묻지 않는 도구는 목록·기다리기만, 도구 목록·안내 글"
pass "우편함: session_spawn → sub 한 턴 → session_wait가 마지막 글을 그대로, 틀·보낸 이(agent·세션)·받은 글 이벤트, sub에는 띄우기가 없다"
# 캔버스 자리는 main 폴더: 하위 폴더의 sub에는 main 폴더의 캔버스 폴더를 --add-dir로 (권한 모드는 그대로), 안내 글도 main 폴더의 캔버스.
# 늘 고쳐 둘 캔버스는 main에만
python3 -I - "$("$BIN" events "$ORCH" | grep '"kind":"agent_launch"' | head -1)" "$("$BIN" events "$SUBA" | grep '"kind":"agent_launch"' | head -1)" "$SANDBOX/orch" <<'PY' || fail "하위 폴더 sub의 캔버스 (위 오류)"
import json, os, sys
main, sub = (json.loads(a)["payload"] for a in sys.argv[1:3])
want = os.path.join(os.path.realpath(sys.argv[3]), ".porchr", "canvas")
groups = lambda l: {g["group"]: g["args"] for g in l["args"]}
assert "add_dir" not in groups(main), groups(main)
d = groups(sub)["add_dir"]
assert d[0] == "--add-dir" and os.path.realpath(os.path.dirname(os.path.dirname(d[1]))) == os.path.realpath(sys.argv[3]) and d[1].endswith("/.porchr/canvas"), d
mi, si = main["mcpServers"][0]["instructions"], sub["mcpServers"][0]["instructions"]
assert "  - 결정: 사용자와 정한 것\n  - f-1/계획" in mi, mi
assert "porchr canvas:" in si and d[1] in si and "사용자와 정한 것" not in si, si
assert d[1] in mi, ("main과 sub의 캔버스 폴더가 같다", mi)
PY
# 기록에 남긴 안내 글·도구 설명은 MCP 서버가 정말 내는 것과 같다: 기록의 명령과 인자 그대로 띄워 맞댄다. 결과가 저절로 간다는 말은 main이 띄운
# sub에만 (사용자가 만든 sub는 --no-sub-reports)
mkdir -p "$SANDBOX/orch/u"
SUBU="$("$BIN" new --cwd "$SANDBOX/orch/u" --parent "$ORCH")"
"$BIN" prompt "$SUBU" "사용자가 만든 sub" --wait > /dev/null
python3 -I - "$("$BIN" events "$ORCH" | grep '"kind":"agent_launch"' | head -1)" "$("$BIN" events "$SUBA" | grep '"kind":"agent_launch"' | head -1)" "$("$BIN" events "$SUBU" | grep '"kind":"agent_launch"' | head -1)" <<'PY' || fail "기록에 남긴 안내 글과 MCP 서버의 글 (위 오류)"
import json, subprocess, sys
asks = [{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}, {"jsonrpc": "2.0", "id": 2, "method": "tools/list"}]
got = []
for a in sys.argv[1:]:
    m = json.loads(a)["payload"]["mcpServers"][0]
    p = subprocess.Popen([m["command"], *m["args"]], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    r = {}
    for q in asks:
        p.stdin.write(json.dumps(q) + "\n"); p.stdin.flush()
        x = json.loads(p.stdout.readline()); r[x["id"]] = x["result"]
    p.stdin.close(); p.wait(10)
    assert r[1]["instructions"] == m["instructions"], (r[1]["instructions"], m["instructions"])
    assert [(t["name"], t["description"], t["inputSchema"]) for t in r[2]["tools"]] == [(t["name"], t["description"], t["inputSchema"]) for t in m["tools"]], r[2]["tools"]
    got.append(("--no-sub-reports" in m["args"], "goes back to it by itself" in m["instructions"], "its last message comes to you" in m["instructions"]))
assert got == [(False, False, True), (False, True, False), (True, False, False)], got
PY
printf "$KO" > "$PORCHR_CONFIG"
pass "안내 글: 기록에 남긴 것과 MCP 서버가 내는 것이 같고, 결과가 저절로 간다는 말은 main이 띄운 sub에만"
pass "캔버스: 하위 폴더 sub에 main 폴더 캔버스의 --add-dir, 안내 글의 자리도 main 폴더, 늘 고쳐 둘 캔버스([canvas] keep)는 main 안내 글에만 사용자 글 그대로"
# 하위 폴더 sub를 띄우기 전에 main 캔버스 폴더를 만든다 (claude는 뜰 때 없는 폴더를 --add-dir로 더하지 않는다: 그러면 첫 캔버스를 쓸 때
# 권한을 묻는다). [canvas] enabled = false면 만들지 않는다
C75="$SANDBOX/c75"; mkdir -p "$C75/sub"
SC75="$("$BIN" new --cwd "$C75")"
SC75S="$("$BIN" new --cwd "$C75/sub" --parent "$SC75")"
[ -e "$C75/.porchr" ] && fail "아직 캔버스 폴더가 없다"
"$BIN" prompt "$SC75S" "하위 폴더 sub" --wait > /dev/null
[ -d "$C75/.porchr/canvas" ] || fail "하위 폴더 sub를 띄우기 전에 main 캔버스 폴더를 만든다"
[ "$("$BIN" events "$SC75S" | grep '"kind":"agent_launch"' | grep -c '"--add-dir","[^"]*/c75/.porchr/canvas"')" = 1 ] || fail "--add-dir이 그 폴더: $("$BIN" events "$SC75S" | grep '"kind":"agent_launch"')"
printf "$KO"'[canvas]\nenabled = false\n' > "$PORCHR_CONFIG"
C75O="$SANDBOX/c75off"; mkdir -p "$C75O/sub"
SC75O="$("$BIN" new --cwd "$C75O")"
SC75OS="$("$BIN" new --cwd "$C75O/sub" --parent "$SC75O")"
"$BIN" prompt "$SC75OS" "캔버스 끔" --wait > /dev/null
[ -e "$C75O/.porchr" ] && fail "캔버스를 끄면 폴더를 만들지 않는다"
printf "$KO" > "$PORCHR_CONFIG"
pass "하위 폴더 sub를 띄우기 전에 main 캔버스 폴더를 만든다 (끄면 만들지 않는다)"

# ①-2 기다리는 동안 sub가 잇달아 두 턴을 했다 (도는 sub에 글을 더 보냈다): session_wait는 두 턴의 글을 모두 끝난 까닭과 같이 준다.
# 앞 턴의 끝 보고도 받아 가서 main 우편함에 남지 않는다 (남으면 main이 그 보고로 턴을 또 열고, 흐름 넘기기가 거절된다)
script orch4.0 '{"calls":[{"name":"session_spawn","arguments":{"message":"e를 맡아 줘","cwd":"e"}},{"name":"session_send","arguments":{"session_id":"$spawned","message":"하나 더 해 줘"}},{"name":"session_wait","arguments":{"session_ids":["$spawned"]}}],"reply":"main4 끝"}'
script e.0 '{"sleep":0.6,"reply":"e 첫 결과"}'
script e.1 '{"reply":"e 둘째 결과"}'
ORCH4="$("$BIN" new --cwd "$SANDBOX/orch4")"
"$BIN" prompt "$ORCH4" "e에게 두 가지를 맡겨" --wait > /dev/null
SUBE="$(sub_in "$ORCH4" e)"
[ "$(turns_of "$SUBE")" = 2 ] || fail "sub e는 두 턴을 했다: $(turns_of "$SUBE")"
W="$(mcp_of orch4 session_wait)"
python3 -I -c '
import json, sys
r = json.loads(sys.argv[1]); t = r["text"]
assert not r["isError"], r
assert "e 첫 결과" in t and "e 둘째 결과" in t and t.index("e 첫 결과") < t.index("e 둘째 결과"), t
assert "2 turns ended" in t and t.count("ended normally (end_turn)") == 2, t
' "$W" || fail "session_wait가 잇단 두 턴의 글을 모두, 끝난 까닭과: $W"
sleep 0.5
[ "$(turns_of "$ORCH4")" = 1 ] || fail "받아 간 두 끝 보고로 main이 턴을 또 열지 않는다: $(turns_of "$ORCH4")"
[ ! -s "$TMP/state/sessions/$ORCH4/inbox.jsonl" ] || fail "두 끝 보고 모두 main 우편함에 남지 않는다: $(cat "$TMP/state/sessions/$ORCH4/inbox.jsonl")"
pass "우편함: session_wait는 기다리는 동안 끝난 턴의 글을 모두 끝난 까닭과 같이, 받아 간 끝 보고는 모두 우편함에서 뺀다"

# ② 기다리지 않고 끝낸 main: sub가 끝나면 그 마지막 글이 main 우편함으로 가서 main이 스스로 턴을 시작한다
# ③ 도는 세션에 보낸 글(사용자 porchr send)은 그 턴 뒤에 전한다 (사용자가 보낸 글이라 틀이 없다, 끝 보고도 하지 않는다)
script orch2.0 '{"calls":[{"name":"session_spawn","arguments":{"message":"b를 맡아 줘","cwd":"b"}}],"reply":"기다리지 않고 쉰다"}'
script orch2.1 '{"reply":"보고 받음"}'
script b.0 '{"sleep":1.2,"reply":"b 결과"}'
script b.1 '{"reply":"추가 일 끝"}'
ORCH2="$("$BIN" new --cwd "$SANDBOX/orch2")"
"$BIN" prompt "$ORCH2" "b에게 맡기고 쉬어" --wait > /dev/null
SUBB="$(sub_in "$ORCH2" b)"
[ -n "$SUBB" ] || fail "orch2가 sub b를 띄운다"
wait_state "$SUBB" running || fail "sub b가 돈다"
[ "$(turn_of "$SUBB")" = "session $ORCH2 -" ] || fail "main이 띄운 sub의 턴은 다른 세션이 연 턴 (도는 중이라 끝 까닭 없음): $(turn_of "$SUBB")"
[ "$(turn_of "$ORCH2")" = "user - end_turn" ] || fail "사용자 글로 연 main 턴의 끝: $(turn_of "$ORCH2")"
OUT="$("$BIN" send "$SUBB" "추가 일도 해 줘")" || fail "porchr send: $OUT"
grep -q "대기" <<<"$OUT" || fail "도는 세션에 보낸 글은 대기: $OUT"
grep -q "^$SUBB .*우편함=1" <<<"$("$BIN" ls)" || fail "ls에 우편함에 기다리는 글 수: $("$BIN" ls)"
wait_for '[ "$(turns_of "$ORCH2")" = 2 ]' || fail "main은 sub의 끝 보고로 스스로 턴을 시작한다: $(turns_of "$ORCH2")"
prompts_of orch2 | sed -n 2p | grep -q 'b 결과' || fail "main이 받은 끝 보고에 sub의 마지막 글 그대로: $(prompts_of orch2)"
"$BIN" events "$ORCH2" | grep '"kind":"session_message"' | grep -q '"fromSessionId":"'"$SUBB"'","kind":"result"' || fail "main 기록에 끝 보고 이벤트: $("$BIN" events "$ORCH2" | grep session_message)"
wait_for '[ "$(turns_of "$SUBB")" = 2 ]' || fail "대기한 글은 sub의 턴이 끝난 뒤에 전한다"
[ "$(prompts_of b | sed -n 2p)" = '"추가 일도 해 줘"' ] || fail "사용자가 보낸 글은 틀 없이 그대로: $(prompts_of b)"
grep '"dir":"in"' "$TMP/state/sessions/$SUBB/raw.jsonl" | grep '"type":"user"' | sed -n 2p | grep -q '"by":"user","client":"porchr-cli"' || fail "porchr send는 보낸 이가 사용자"
sleep 0.5
[ "$(turns_of "$ORCH2")" = 2 ] || fail "사용자가 연 sub 턴의 끝은 main에 보고하지 않는다: $(turns_of "$ORCH2")"
[ "$(turn_of "$ORCH2")" = "session $SUBB end_turn" ] || fail "sub의 끝 보고로 연 main 턴은 다른 세션이 연 턴: $(turn_of "$ORCH2")"
[ "$(turn_of "$SUBB")" = "user - end_turn" ] || fail "porchr send로 연 턴은 사용자가 연 턴: $(turn_of "$SUBB")"
pass "우편함: 기다리지 않은 main은 sub의 끝 보고로 턴을 시작한다, 도는 세션에 보낸 글은 턴 뒤에 (porchr send)"

# ③-1 백그라운드 작업을 남기고 끝난 sub (porchr#106): 첫 보고에 남은 작업 수와 보고가 더 온다는 말, 작업이 끝나 sub가 스스로 연 턴의 끝도
# main에. session_wait·session_list도 남은 작업 수를 말하고, 기다림은 작업이 끝날 때까지 막지 않는다
mkdir -p "$SANDBOX/orch5/bg" "$SANDBOX/orch6/bg6"
script orch5.0 '{"calls":[{"name":"session_spawn","arguments":{"message":"시험을 돌려 줘","cwd":"bg"}}],"reply":"맡기고 쉰다"}'
script orch5.1 '{"calls":[{"name":"session_list","arguments":{}}],"reply":"중간 보고를 받았다"}'
script orch5.2 '{"reply":"진짜 결과를 받았다"}'
script bg.0 '{"tasks":["cargo test"],"reply":"시험이 도는 중이다","later":{"delay":1.5,"gap":0.3,"reply":"3개 실패"}}'
ORCH5="$("$BIN" new --cwd "$SANDBOX/orch5")"
"$BIN" prompt "$ORCH5" "시험을 맡기고 쉬어" --wait > /dev/null
SUBBG="$(sub_in "$ORCH5" bg)"
wait_for '[ "$(turns_of "$ORCH5")" = 3 ]' || fail "sub가 스스로 연 턴의 끝도 main에 보고한다: 턴 $(turns_of "$ORCH5"), $(prompts_of orch5)"
prompts_of orch5 | sed -n 2p | grep -q 'its turn ended (end_turn) with 1 background task still running; its last message' || fail "첫 보고에 남은 백그라운드 작업 수: $(prompts_of orch5 | sed -n 2p)"
prompts_of orch5 | sed -n 2p | grep -q 'This may not be its final result' || fail "첫 보고에 보고가 더 온다는 말: $(prompts_of orch5 | sed -n 2p)"
prompts_of orch5 | sed -n 3p | grep -q '3개 실패' || fail "둘째 보고는 스스로 연 턴의 마지막 글: $(prompts_of orch5 | sed -n 3p)"
prompts_of orch5 | sed -n 3p | grep -q 'background task' && fail "작업이 다 끝난 보고에는 남은 작업이 없다: $(prompts_of orch5 | sed -n 3p)"
mcp_of orch5 session_list | grep -q '(1 background task)' || fail "session_list에 남은 백그라운드 작업 수: $(mcp_of orch5 session_list)"
[ "$(turn_of "$SUBBG")" = "agent $ORCH5 end_turn" ] || fail "스스로 연 턴에 그 일을 맡긴 세션: $(turn_of "$SUBBG")"
script orch6.0 '{"calls":[{"name":"session_spawn","arguments":{"message":"시험을 돌려 줘","cwd":"bg6"}},{"name":"session_wait","arguments":{"session_ids":["$spawned"]}}],"reply":"기다렸다"}'
script orch6.1 '{"reply":"진짜 결과를 받았다"}'
script bg6.0 '{"tasks":["cargo test"],"reply":"시험이 도는 중이다","later":{"delay":1.5,"reply":"모두 통과"}}'
ORCH6="$("$BIN" new --cwd "$SANDBOX/orch6")"
"$BIN" prompt "$ORCH6" "시험을 맡기고 기다려" --wait > /dev/null
mcp_of orch6 session_wait | grep -q '1 background task still running' || fail "session_wait는 막지 않고 남은 작업 수를 말한다: $(mcp_of orch6 session_wait)"
wait_for '[ "$(turns_of "$ORCH6")" = 2 ]' || fail "기다림이 첫 보고를 받아 갔어도 스스로 연 턴의 끝은 온다: $(turns_of "$ORCH6")"
prompts_of orch6 | sed -n 2p | grep -q '모두 통과' || fail "기다린 main이 받은 진짜 결과: $(prompts_of orch6)"
pass "우편함: 백그라운드 작업을 남긴 sub는 남은 수와 같이 보고하고, 스스로 연 턴의 끝도 main에 보고한다 (porchr#106)"

# ④ 같이 도는 sub 상한 (설정 max_running_subs), ⑤ 같은 글 되풀이는 버린다
printf "$KO"'[orchestration]\nmax_running_subs = 1\n' > "$PORCHR_CONFIG"
script orch3.0 '{"calls":[{"name":"session_spawn","arguments":{"message":"c를 맡아 줘","cwd":"c"}},{"name":"session_spawn","arguments":{"message":"d를 맡아 줘","cwd":"d"}},{"name":"session_send","arguments":{"session_id":"$spawned","message":"덧붙임"}},{"name":"session_send","arguments":{"session_id":"$spawned","message":"덧붙임"}}],"reply":"main3 끝"}'
script c.0 '{"sleep":1.0,"reply":"c 결과"}'
ORCH3="$("$BIN" new --cwd "$SANDBOX/orch3")"
"$BIN" prompt "$ORCH3" "둘에게 맡겨" --wait > /dev/null
mcp_of orch3 session_spawn | sed -n 2p | grep -q '"isError": true' || fail "상한을 넘는 띄우기는 도구 오류: $(mcp_of orch3 session_spawn)"
mcp_of orch3 session_spawn | sed -n 2p | grep -q 'max_running_subs' || fail "상한 오류 글에 설정 이름: $(mcp_of orch3 session_spawn)"
[ -z "$(sub_in "$ORCH3" d)" ] || fail "상한을 넘으면 sub를 만들지 않는다"
mcp_of orch3 session_send | sed -n 1p | grep -q '"isError": false' || fail "도는 sub에 보내기: $(mcp_of orch3 session_send)"
mcp_of orch3 session_send | sed -n 2p | grep -q '"isError": true' || fail "아직 전하지 않은 같은 글은 버린다: $(mcp_of orch3 session_send)"
pass "우편함: 같이 도는 sub 상한(도구 오류, 만들지 않는다), 같은 글 되풀이는 버린다"

# ⑥ 받기 끔 (설정 inbound = "refuse"): 다른 세션의 글은 받지 않는다. 사용자의 porchr send는 받는다
printf "$KO"'[orchestration]\ninbound = "refuse"\n' > "$PORCHR_CONFIG"
PEER="$("$BIN" new --cwd "$SANDBOX/peer")"
script orch.1 '{"calls":[{"name":"session_send","arguments":{"session_id":"'"$PEER"'","message":"받기 끔 시험"}}],"reply":"x"}'
"$BIN" prompt "$ORCH" "peer에게" --wait > /dev/null
mcp_of orch session_send | tail -1 | grep -q '"isError": true' || fail "받기를 끄면 보내기는 도구 오류: $(mcp_of orch session_send)"
mcp_of orch session_send | tail -1 | grep -q 'inbound' || fail "받기 끔 오류 글에 설정 이름: $(mcp_of orch session_send)"
OUT="$("$BIN" send "$PEER" "사용자는 보낸다")" || fail "받기를 꺼도 사용자의 porchr send는 받는다: $OUT"
wait_for '[ "$(turns_of "$PEER")" = 1 ]' || fail "쉬던 세션은 사용자가 보낸 글로 턴을 시작한다"
printf "$KO" > "$PORCHR_CONFIG"
pass "우편함: 받기 끔이면 다른 세션의 글은 도구 오류, 사용자의 porchr send는 받는다"

# ⑥-2 다른 세션의 대화 읽기 (porchr#63, `session_read`): 기본은 턴을 연 글과 마지막 에이전트 글만 (생각·도구 호출·중간 글은 뺀 수만),
# work면 그것도 (도구 호출은 제목 한 줄). 몇 턴·어느 턴 앞까지를 고른다. 도구를 부르다 끝난 턴은 중간 글을 마지막 글로 치지 않는다
# (session_wait의 마지막 글도 같은 경계)
mkdir -p "$SANDBOX/talk" "$SANDBOX/reader"
aline() { printf '{"type":"assistant","message":{"id":"%s","role":"assistant","model":"claude-opus-4-8","content":[%s]},"parent_tool_use_id":null}' "$1" "$2"; }
TOOLRES='{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tt%s","content":"도구가 낸 긴 결과"}]},"parent_tool_use_id":null}'
WORK0="$(aline m0a '{"type":"thinking","thinking":"속으로 생각"}'),$(aline m0b '{"type":"text","text":"먼저 찾아보겠다"}'),$(aline m0c '{"type":"tool_use","id":"tt0","name":"Bash","input":{"command":"ls 색"}}'),$(printf "$TOOLRES" 0)"
WORK1="$(aline m1b '{"type":"text","text":"다시 찾아보겠다"}'),$(aline m1c '{"type":"tool_use","id":"tt1","name":"Bash","input":{"command":"ls 둘"}}'),$(printf "$TOOLRES" 1)"
script talk.0 '{"lines":['"$WORK0"'],"reply":"결정은 파랑\n둘째 줄 그대로"}'
script talk.1 '{"lines":['"$WORK1"']}'
script talk.2 '{"reply":"셋째 답"}'
TALK="$("$BIN" new --cwd "$SANDBOX/talk")"
"$BIN" prompt "$TALK" "무슨 색으로 할까" --wait > /dev/null
"$BIN" prompt "$TALK" "한 번 더 봐" --wait > /dev/null
READER="$("$BIN" new --cwd "$SANDBOX/reader")"
script reader.0 '{"calls":[{"name":"session_wait","arguments":{"session_ids":["'"$TALK"'"],"timeout_seconds":1}}],"reply":"봤다"}'
"$BIN" prompt "$READER" "talk의 마지막 글" --wait > /dev/null
W="$(mcp_of reader session_wait)"
python3 -I -c '
import json, sys
r = json.loads(sys.argv[1]); t = r["text"]
assert not r["isError"] and "(it ended without a message after its last tool call" in t and "찾아보겠다" not in t, t
' "$W" || fail "session_wait: 도구를 부르고 글 없이 끝난 턴의 중간 글은 마지막 글이 아니다: $W"
"$BIN" prompt "$TALK" "셋째" --wait > /dev/null
script reader.1 '{"calls":[{"name":"session_read","arguments":{"session_id":"'"${TALK:0:8}"'"}},{"name":"session_read","arguments":{"session_id":"'"$TALK"'","turns":1,"before_turn":2,"work":true}},{"name":"session_read","arguments":{"session_id":"없는세션"}}],"reply":"읽었다"}'
"$BIN" prompt "$READER" "talk의 대화를 읽어" --wait > /dev/null
mcp_of reader session_read > "$TMP/read.jsonl"
python3 -I - "$TMP/read.jsonl" "$TALK" <<'PY' || fail "session_read (위 오류): $(cat "$TMP/read.jsonl")"
import json, sys
rows = [json.loads(l) for l in open(sys.argv[1])]
assert [r["isError"] for r in rows] == [False, False, True], rows
t = rows[0]["text"]
assert sys.argv[2] in t and "3 turns" in t, t
for x in ["[user]\n  무슨 색으로 할까\n", "[agent]\n  결정은 파랑\n  둘째 줄 그대로\n", "한 번 더 봐", "셋째 답"]:
    assert x in t, (x, t)
assert t.index("무슨 색으로 할까") < t.index("결정은 파랑") < t.index("한 번 더 봐") < t.index("셋째 답"), t
for x in ["속으로 생각", "찾아보겠다", "ls 색", "도구가 낸 긴 결과"]:
    assert x not in t, ("작업 과정은 뺀다", x, t)
assert "1 thought, 1 tool call, 1 message" in t, ("뺀 수", t)
w = rows[1]["text"]
for x in ["turn 1 of 3", "속으로 생각", "먼저 찾아보겠다", "ls 색", "결정은 파랑"]:
    assert x in w, (x, w)
assert "도구가 낸 긴 결과" not in w and "한 번 더 봐" not in w, ("도구의 출력과 다른 턴은 없다", w)
assert '"type"' not in t + w and "{" not in t + w, ("JSON이 아니라 평문", t, w)
PY
pass "session_read: 다른 세션의 대화를 평문으로, 기본은 작업 과정을 빼고 (뺀 수만), work면 그것도, 턴 범위. session_wait의 마지막 글도 같은 경계"

# ⑥-3 에이전트가 porchr-ui 화면을 다루는 길 (porchr#53, `ui_view`·`ui_open`): 코어는 붙은 porchr-ui마다 `ui.requested`를 보내고
# `ui.respond`를 모은다 (모두 답하거나 3초). 여기서는 porchr-ui 대신 소켓에 붙는 흉내로 전하는 길만 본다
mkdir -p "$SANDBOX/reader/.porchr/canvas/plan"
printf '# 계획\n' > "$SANDBOX/reader/.porchr/canvas/plan/계획.md"
cat > "$TMP/fake_ui.py" <<'PY'
# porchr-ui 흉내: hello 뒤 받은 ui.requested를 파일에 적고 답한다 (answer: 화면·연 window, away: 세션이 보이지 않는다, silent: 답하지 않는다)
import json, socket, sys
sock, mode, log, client = sys.argv[1:5]
s = socket.socket(socket.AF_UNIX); s.connect(sock)
send = lambda m: s.sendall((json.dumps({"jsonrpc": "2.0", **m}) + "\n").encode())
send({"id": 1, "method": "core.hello", "params": {"client": client, "version": "0", "protocol": 2}})
SCREEN = {"tabs": [
    {"tab": 1, "current": True, "windows": [{"window": 1, "current": True, "shows": "session", "sessionId": "s-reader", "name": "읽는 세션"}, {"window": 4, "shows": "canvas", "name": "plan/옛것", "path": "/w/옛것.md"}],
     "layout": {"split": "row", "parts": [{"window": 1}, {"window": 4}]}},
    {"tab": 2, "windows": [{"window": 2, "current": True, "shows": "welcome"}], "layout": {"window": 2}}]}
buf = b""
while True:
    d = s.recv(65536)
    if not d: break
    buf += d
    while b"\n" in buf:
        line, buf = buf.split(b"\n", 1)
        m = json.loads(line)
        if m.get("id") == 1:
            print("ready", flush=True)
        if m.get("method") != "ui.requested": continue
        p = m["params"]
        with open(log, "a", encoding="utf-8") as f: f.write(json.dumps({"mode": mode, **p}, ensure_ascii=False) + "\n")
        if mode == "silent": continue
        a = {"status": "not_shown"} if mode == "away" else {"status": "done", "screen": SCREEN} if p["kind"] == "view" else {"status": "done", "window": 7, "tab": 1}
        send({"id": 2, "method": "ui.respond", "params": {"requestId": p["requestId"], "answer": a}})
PY
fake_ui() { # <모드> [이름]: 흉내를 띄우고 붙을 때까지 기다린다
  : > "$TMP/fake-ui-$1.out"
  python3 -I "$TMP/fake_ui.py" "$PORCHR_SOCKET" "$1" "$TMP/ui-req.jsonl" "${2:-porchr-ui}" > "$TMP/fake-ui-$1.out" 2>&1 &
  UI_PID=$!
  wait_for 'grep -q ready "$TMP/fake-ui-'"$1"'.out"' || fail "porchr-ui 흉내($1)가 붙지 않았다: $(cat "$TMP/fake-ui-$1.out")"
}
: > "$TMP/ui-req.jsonl"
# 붙은 porchr-ui가 없으면 바로 (다른 이름의 연결에는 보내지 않는다)
fake_ui silent other-client; OTHER_PID=$UI_PID
script reader.2 '{"calls":[{"name":"ui_view","arguments":{}}],"reply":"x"}'
T0="$(python3 -I -c 'import time; print(time.time())')"
"$BIN" prompt "$READER" "화면을 봐" --wait > /dev/null
python3 -I -c 'import sys,time; d=time.time()-float(sys.argv[1]); assert d < 2.5, d' "$T0" || fail "붙은 porchr-ui가 없으면 기다리지 않는다"
mcp_of reader ui_view | grep -q 'No porchr-ui is open' || fail "붙은 porchr-ui가 없다고 답한다: $(mcp_of reader ui_view)"
[ ! -s "$TMP/ui-req.jsonl" ] || fail "porchr-ui가 아닌 연결에는 청을 보내지 않는다: $(cat "$TMP/ui-req.jsonl")"
kill "$OTHER_PID" 2>/dev/null; wait "$OTHER_PID" 2>/dev/null || true
# 붙은 둘: 하나는 따르고 하나는 그 세션이 보이지 않는다. 캔버스는 이름으로, 세션은 앞부분으로 청하고 코어가 절대 경로·전체 id로 푼다
fake_ui answer; UI1=$UI_PID
fake_ui away; UI2=$UI_PID
script reader.3 '{"calls":[{"name":"ui_view","arguments":{}},{"name":"ui_open","arguments":{"canvas":"plan/계획","where":"right"}},{"name":"ui_open","arguments":{"session_id":"'"${TALK:0:8}"'","where":"tab"}},{"name":"ui_open","arguments":{"canvas":"없는 것","where":"right"}},{"name":"ui_open","arguments":{"canvas":"'"$SANDBOX"'/notes.md","window":4}},{"name":"ui_open","arguments":{"canvas":"plan/계획"}}],"reply":"x"}'
"$BIN" prompt "$READER" "오른쪽에 열어" --wait > /dev/null
{ mcp_of reader ui_view | tail -1; mcp_of reader ui_open; } > "$TMP/ui-tools.jsonl"
python3 -I - "$TMP/ui-tools.jsonl" "$TMP/ui-req.jsonl" "$READER" "$TALK" "$SANDBOX/reader" <<'PY' || fail "ui_view·ui_open (위 오류): $(cat "$TMP/ui-tools.jsonl" "$TMP/ui-req.jsonl")"
import json, os, sys
rows = [json.loads(l) for l in open(sys.argv[1])]
assert [r["isError"] for r in rows] == [False, False, False, True, True, True], rows
v = rows[0]["text"]
for x in ["tab 1", "window 1", "읽는 세션", "window 4", "plan/옛것", "tab 2", "1 | 4"]:
    assert x in v, (x, v)
assert "window 7" in rows[1]["text"] and "tab 1" in rows[1]["text"], rows[1]
assert "plan/계획" in rows[3]["text"], ("없는 이름이면 있는 캔버스를 알린다", rows[3])
reqs = [json.loads(l) for l in open(sys.argv[2])]
mine = [r for r in reqs if r["mode"] == "answer"]
assert [r["kind"] for r in mine] == ["view", "open", "open"], ("받을 수 없는 청은 porchr-ui에 가지 않는다", reqs)
assert len(reqs) == 2 * len(mine) and all(r["sessionId"] == sys.argv[3] for r in reqs), reqs
assert os.path.realpath(mine[1]["open"]["canvas"]) == os.path.join(os.path.realpath(sys.argv[5]), ".porchr/canvas/plan/계획.md") and mine[1]["open"]["place"] == "right", mine[1]
assert mine[2]["open"] == {"sessionId": sys.argv[4], "place": "tab"}, mine[2]
PY
kill "$UI1" 2>/dev/null; wait "$UI1" 2>/dev/null || true
# 남은 하나는 세션이 보이지 않는다, 답하지 않는 porchr-ui는 3초까지만 기다린다
fake_ui silent; UI3=$UI_PID
script reader.4 '{"calls":[{"name":"ui_view","arguments":{}}],"reply":"x"}'
T0="$(python3 -I -c 'import time; print(time.time())')"
"$BIN" prompt "$READER" "다시 봐" --wait > /dev/null
python3 -I -c 'import sys,time; d=time.time()-float(sys.argv[1]); assert 2.9 < d < 6, d' "$T0" || fail "답하지 않는 porchr-ui는 3초까지 기다린다"
V="$(mcp_of reader ui_view | tail -1)"
grep -q 'shows this session' <<<"$V" && grep -q '1 porchr-ui did not answer' <<<"$V" || fail "세션이 보이는 porchr-ui가 없다·답하지 않은 수: $V"
kill "$UI2" "$UI3" 2>/dev/null; wait "$UI2" "$UI3" 2>/dev/null || true
pass "화면 도구: ui_view·ui_open → 붙은 porchr-ui에만 ui.requested → ui.respond를 모아 돌려준다, 없으면 바로·답이 없으면 3초, 캔버스 이름·세션 앞부분은 코어가 푼다"

# 끄기 ([ui_tools] enabled = false): 다음에 띄울 때부터 두 도구와 설명이 없다 (다른 도구는 그대로)
printf "$KO"'[ui_tools]\nenabled = false\n' > "$PORCHR_CONFIG"
NOUI="$("$BIN" new --cwd "$SANDBOX/reader")"
"$BIN" prompt "$NOUI" "화면 도구 없이" --wait > /dev/null
python3 -I - "$("$BIN" events "$READER" | grep '"kind":"agent_launch"' | head -1)" "$("$BIN" events "$NOUI" | grep '"kind":"agent_launch"' | head -1)" <<'PY' || fail "[ui_tools] enabled = false (위 오류)"
import json, sys
on, off = (json.loads(a)["payload"]["mcpServers"][0] for a in sys.argv[1:3])
names = lambda m: [t["name"] for t in m["tools"]]
assert names(on) == names(off) + ["ui_view", "ui_open"] and "ui_view" in on["allowedTools"] and "ui_open" not in on["allowedTools"], (names(on), on["allowedTools"])
assert not any(n.startswith("ui_") for n in names(off) + off["allowedTools"]), (names(off), off["allowedTools"])
assert "session_read" in names(off) and "session_read" in off["allowedTools"], off["allowedTools"]
PY
printf "$KO" > "$PORCHR_CONFIG"
pass "화면 도구 끄기: [ui_tools] enabled = false면 ui_view·ui_open이 없다. 읽기만 하는 session_read·ui_view는 묻지 않고 ui_open은 권한 모드대로"

# ⑦ 우회 모드 세션: 보낸 세션이 우회 모드가 아니면 잡아 두고 사용자가 허락하면 전한다 (권한 요청 창을 다시 쓴다)
# ⑧ 코어를 다시 띄워도 우편함의 글(잡아 둔 글)이 남는다
BYP="$("$BIN" new --cwd "$SANDBOX/peer" --permission-mode bypassPermissions)"
script orch.2 '{"calls":[{"name":"session_send","arguments":{"session_id":"'"$BYP"'","message":"우회 세션에 보낸 글"}}],"reply":"x"}'
"$BIN" prompt "$ORCH" "우회 세션에" --wait > /dev/null
mcp_of orch session_send | tail -1 | grep -q '"isError": false' || fail "잡아 둔 것도 보내기는 성공: $(mcp_of orch session_send)"
mcp_of orch session_send | tail -1 | grep -q 'held' || fail "보낸 쪽에 잡아 뒀다고 알린다: $(mcp_of orch session_send)"
grep "^$BYP " <<<"$("$BIN" ls)" | grep -q "권한대기=1" || fail "잡아 둔 글은 받는 세션의 답 대기: $("$BIN" ls)"
"$BIN" events "$BYP" | grep -q '"kind":"permission_request"' || fail "받는 세션에 권한 요청 이벤트"
[ "$(turns_of "$BYP")" = 0 ] || fail "허락 전에는 전하지 않는다"
"$BIN" stop > /dev/null
grep -q "우회 세션에 보낸 글" "$TMP/state/sessions/$BYP/inbox.jsonl" || fail "우편함 파일이 원본: $(cat "$TMP/state/sessions/$BYP/inbox.jsonl" 2>&1)"
grep "^$BYP " <<<"$("$BIN" ls)" | grep -q "권한대기=1" || fail "코어를 다시 띄워도 잡아 둔 글이 남는다: $("$BIN" ls)"
"$BIN" allow "$BYP" > /dev/null || fail "잡아 둔 글을 허락한다"
wait_for '[ "$(turns_of "$BYP")" = 1 ]' || fail "허락하면 전한다"
prompts_of peer | tail -1 | grep -q "우회 세션에 보낸 글" || fail "우회 세션이 받은 글: $(prompts_of peer)"
grep -q -- '"--permission-mode", "bypassPermissions"' "$TMP/argv-mail.log" || fail "우회 세션은 우회 모드로 뜬다"
"$BIN" stop > /dev/null
unset PORCHR_FAKE_SCRIPT_DIR PORCHR_FAKE_PROMPT_LOG PORCHR_FAKE_MCP_LOG
pass "우편함: 우회 모드 세션은 잡아 두고(답 대기) 허락하면 전한다, 우편함 파일이 원본이라 코어를 다시 띄워도 남는다"

# 흐름: main이 flow_handoff(보고) → 코어가 사용자에게 묻는다(권한 요청 창을 다시 쓴다) → 승인하면 그 턴이
# 끝난 뒤 같은 폴더에 새 맥락의 다음 main이 생기고 첫 글이 보고 그대로 + porchr의 틀 / 흐름 파일·보고 파일이 원본 / 거절하면 그 턴이
# 이어진다 / 보고 파일을 고쳐서 승인 / 코어를 다시 띄워도 흐름이 남는다 / sub는 넘기지 못한다 / 사용자가 직접 넘기기 / 문을 끄면 묻지 않는다
# 단계마다 새 프로세스가 같은 폴더에 뜬다: 각본은 `<폴더>.g<몇째 프로세스>.<n>.json` (fake_claude.py)
export PORCHR_FAKE_SCRIPT_DIR="$TMP/script" PORCHR_FAKE_PROMPT_LOG="$TMP/prompts.log" PORCHR_FAKE_MCP_LOG="$TMP/mcp.log"
mkdir -p "$SANDBOX/flow/fsub" "$SANDBOX/flowg"
flow_dir() { dirname "$(grep -l "\"$1\"" "$TMP"/state/flows/*/flow.json | head -1)"; }
flow_py() { python3 -I -c "import json,sys; f=json.load(open(sys.argv[1]+'/flow.json')); $2" "$(flow_dir "$1")"; }
step_sessions() { flow_py "$1" 'print(" ".join(s["sessionId"] for s in f["steps"]))'; }
events_kinds() { "$BIN" events "$1" | python3 -I -c 'import json,sys; print(" ".join(json.loads(l)["kind"] for l in sys.stdin))'; }

# ① 넘기기 → 승인 → 다음 main
script flow.g0.0 '{"calls":[{"name":"flow_handoff","arguments":{"report":"# 요청 파악 보고\n- 목표: 흐름 시험\n- 남은 것: 분석"}}],"reply":"넘겼다"}'
script flow.g1.0 '{"reply":"보고를 받았다"}'
F1="$("$BIN" new --cwd "$SANDBOX/flow")"
"$BIN" prompt "$F1" "흐름 시작" --wait > "$TMP/flow1.txt" &
P=$!
wait_state "$F1" awaiting_permission || fail "flow_handoff는 사용자 승인을 기다린다 (권한 대기): $("$BIN" ls)"
grep "^$F1 " <<<"$("$BIN" ls)" | grep -q "권한대기=1" || fail "승인 질문은 그 세션의 답 대기: $("$BIN" ls)"
"$BIN" events "$F1" | grep '"kind":"permission_request"' | grep -q '"requestId":"porchr-flow-' || fail "코어가 낸 질문은 porchr-flow- 요청: $("$BIN" events "$F1" | grep permission_request)"
FD="$(flow_dir "$F1")"
[ -d "$FD" ] || fail "넘기기를 청하면 흐름 폴더가 생긴다: $(ls "$TMP/state/flows" 2>&1)"
[ "$(cat "$FD/01-Step-1.md")" = "$(printf '# 요청 파악 보고\n- 목표: 흐름 시험\n- 남은 것: 분석')" ] || fail "보고 파일은 에이전트가 쓴 보고 그대로: $(cat "$FD"/01-*.md 2>&1)"
answer allow "$F1" || fail "승인"
wait "$P"
mcp_of flow flow_handoff | head -1 | grep -q 'approved' || fail "승인하면 도구 결과가 그렇다고: $(mcp_of flow flow_handoff)"
wait_for '[ "$(step_sessions "$F1" | wc -w | tr -d " ")" = 2 ]' || fail "승인한 턴이 끝나면 다음 단계 세션: $(cat "$FD/flow.json")"
F2="$(step_sessions "$F1" | cut -d' ' -f2)"
[ "$(meta_of "$F2" cwd)" = "$(meta_of "$F1" cwd)" ] || fail "다음 main은 같은 폴더"
[ -z "$(meta_of "$F2" parentSessionId)" ] || fail "다음 단계는 main (sub가 아니다)"
flow_py "$F1" 'assert [s["name"] for s in f["steps"]] == ["Step 1", "Step 2"], f; assert f["steps"][0]["handoff"]["state"] == "done", f' || fail "흐름 파일: 단계 이름(틀이 없으면 Step N, 영어 하나)과 넘김 상태: $(cat "$FD/flow.json")"
wait_for '[ "$(turns_of "$F2")" = 1 ]' || fail "다음 main은 보고로 첫 턴을 연다"
prompts_of flow | sed -n 2p | grep -q 'Flow handoff' || fail "다음 main이 받은 첫 글에 porchr의 틀: $(prompts_of flow)"
prompts_of flow | sed -n 2p | grep -qF '# 요청 파악 보고\n- 목표: 흐름 시험\n- 남은 것: 분석' || fail "다음 main이 받은 첫 글에 보고 그대로: $(prompts_of flow)"
prompts_of flow | sed -n 2p | grep -q 'step 2 \\"Step 2\\"' || fail "틀에 이 단계의 번호·이름: $(prompts_of flow)"
prompts_of flow | sed -n 2p | grep -q 'This step:\|last step' && fail "틀이 없으면 할 일 줄·마지막 단계 줄이 없다: $(prompts_of flow | sed -n 2p)"
[ "$(events_kinds "$F2" | cut -d' ' -f1)" = flow_handoff ] || fail "다음 세션 맨 앞에 이어짐 이벤트: $(events_kinds "$F2")"
# 언제 와도 되는 둘은 뺀다: session_renamed(첫 질문을 보낼 때 물은 세션 제목의 답), MCP 서버 상태만 든 session_state(claude가 뜰 때 물은 mcp_status의 답)
"$BIN" events "$F1" | python3 -I -c 'import sys,json
E=[json.loads(l) for l in sys.stdin if l.strip()]
k=[e["kind"] for e in E if e["kind"] != "session_renamed" and not (e["kind"] == "session_state" and set(e["payload"]) == {"mcpServers"})]
assert k[-1] == "flow_handoff" and max(i for i,x in enumerate(k) if x == "turn_ended") < k.index("flow_handoff"), k' || fail "앞 세션은 턴 끝 뒤에 이어짐 이벤트: $(events_kinds "$F1")"
"$BIN" events "$F2" | grep '"kind":"session_message"' | grep -q '"fromSessionId":"'"$F1"'","kind":"handoff"' || fail "다음 main 기록에 받은 보고 이벤트: $("$BIN" events "$F2" | grep session_message)"
grep '"dir":"in"' "$TMP/state/sessions/$F2/raw.jsonl" | grep '"type":"user"' | head -1 | grep -q '"by":"agent","fromSession":"'"$F1"'"' || fail "원본의 보낸 이는 앞 단계의 에이전트"
grep "^$F2 " <<<"$("$BIN" ls)" | grep -q "단계=2(Step 2)" || fail "ls에 흐름의 단계: $("$BIN" ls)"
OUT="$("$BIN" flow ls)"; grep -q "2\. Step 2" <<<"$OUT" || fail "porchr flow ls: $OUT"
# 출력을 받아 두고 본다 (pipefail에서 grep -q가 먼저 닫으면 porchr가 SIGPIPE로 끝난다)
OUT="$("$BIN" events "$F1" --text)"; grep -q '\[흐름\] 단계 1 "Step 1"' <<<"$OUT" || fail "events --text에 넘김 줄: $(tail -3 <<<"$OUT")"
pass "흐름: flow_handoff → 승인(코어가 내는 질문) → 턴 끝 뒤 같은 폴더의 다음 main, 첫 글은 틀 + 보고 그대로, 흐름 파일·보고 파일"

# ② 거절하면 그 턴이 이어진다 (도구 결과로 거절과 까닭), 다음 단계는 생기지 않는다
script flow.g1.1 '{"calls":[{"name":"flow_handoff","arguments":{"report":"분석 보고 초안","next_step":"설계"}}],"reply":"계속한다"}'
"$BIN" prompt "$F2" "다음으로" --wait > "$TMP/flow2.txt" &
P=$!
wait_state "$F2" awaiting_permission || fail "둘째 넘기기도 승인을 기다린다"
answer deny "$F2" --message "더 조사해" || fail "거절"
wait "$P"
mcp_of flow flow_handoff | sed -n 2p | grep -q 'rejected' || fail "거절하면 도구 결과가 그렇다고: $(mcp_of flow flow_handoff)"
mcp_of flow flow_handoff | sed -n 2p | grep -q '더 조사해' || fail "거절 까닭이 도구 결과에: $(mcp_of flow flow_handoff)"
grep -q "계속한다" "$TMP/flow2.txt" || fail "거절해도 그 턴은 이어진다: $(cat "$TMP/flow2.txt")"
sleep 0.5
[ "$(step_sessions "$F1" | wc -w | tr -d ' ')" = 2 ] || fail "거절하면 다음 단계가 생기지 않는다"
flow_py "$F1" 'assert "handoff" not in f["steps"][1], f' || fail "거절한 넘기기는 흐름 파일에 남지 않는다: $(cat "$FD/flow.json")"
pass "흐름: 거절하면 도구 결과에 까닭, 그 턴이 이어지고 다음 단계는 생기지 않는다"

# ③ 보고 파일을 고쳐서 승인: 다음 main은 고친 보고를 받는다
script flow.g1.2 '{"calls":[{"name":"flow_handoff","arguments":{"report":"분석 보고 v2"}}],"reply":"넘겼다 2"}'
script flow.g2.0 '{"reply":"셋째 단계"}'
"$BIN" prompt "$F2" "다시 넘겨" --wait > /dev/null &
P=$!
wait_state "$F2" awaiting_permission || fail "셋째 넘기기도 승인을 기다린다"
[ "$(cat "$FD/02-Step-2.md")" = "분석 보고 v2" ] || fail "보고 파일: $(cat "$FD"/02-*.md 2>&1)"
printf '분석 보고 v2\n\n사용자가 고친 줄' > "$FD/02-Step-2.md"
answer allow "$F2" || fail "고쳐서 승인"
wait "$P"
wait_for '[ "$(step_sessions "$F1" | wc -w | tr -d " ")" = 3 ]' || fail "고쳐서 승인해도 다음 단계: $(cat "$FD/flow.json")"
F3="$(step_sessions "$F1" | cut -d' ' -f3)"
wait_for '[ "$(turns_of "$F3")" = 1 ]' || fail "셋째 단계가 첫 턴을 연다"
prompts_of flow | tail -1 | grep -qF '분석 보고 v2\n\n사용자가 고친 줄' || fail "다음 main은 고친 보고를 받는다: $(prompts_of flow | tail -1)"
flow_py "$F1" 'assert f["steps"][1]["handoff"]["edited"] is True and f["steps"][2]["name"] == "Step 3", f' || fail "흐름 파일에 고쳤다는 표시, 다음 단계 이름: $(cat "$FD/flow.json")"
pass "흐름: 보고 파일을 고쳐서 승인하면 다음 main은 고친 보고를 받는다"

# ④ 코어를 다시 띄워도 흐름이 남는다
"$BIN" stop > /dev/null
OUT="$("$BIN" flow ls)"; grep -q "3\. Step 3" <<<"$OUT" || fail "다시 띄워도 흐름이 남는다: $OUT"
grep "^$F3 " <<<"$("$BIN" ls)" | grep -q "단계=3" || fail "다시 띄워도 세션의 단계: $("$BIN" ls)"
OUT="$("$BIN" flow show "$F2")"; grep -q "02-Step-2.md" <<<"$OUT" || fail "porchr flow show (세션으로 찾기)에 보고 파일: $OUT"
pass "흐름: 흐름 파일이 원본이라 코어를 다시 띄워도 남는다 (flow ls·show, ls의 단계)"

# ⑤ sub는 넘기지 못한다 (도구가 없고, 코어도 거절한다)
script fsub.0 '{"reply":"sub 끝"}'
SUBF="$("$BIN" new --cwd "$SANDBOX/flow/fsub" --parent "$F3")"
"$BIN" prompt "$SUBF" "sub 한 턴" --wait > /dev/null
grep '"cwd": "fsub"' "$TMP/mcp.log" | grep '"tools"' | grep -q flow_handoff && fail "sub에는 flow_handoff가 없다"
grep '"cwd": "flow"' "$TMP/mcp.log" | grep '"tools"' | head -1 | grep -q '"flow_handoff"' || fail "main에는 flow_handoff가 있다"
"$BIN" handoff "$SUBF" "sub 보고" > "$TMP/flow-sub.txt" 2>&1 && fail "sub는 넘기지 못한다: $(cat "$TMP/flow-sub.txt")"
pass "흐름: sub에는 flow_handoff가 없고 porchr handoff도 거절한다"

# ⑥ 사용자가 직접 넘기기: 쉬는 세션이면 바로 다음 main (묻지 않는다, 보낸 이는 사용자)
script flow.g3.0 '{"reply":"넷째 단계"}'
OUT="$("$BIN" handoff "$F3" "사용자가 쓴 보고" --next "마무리")" || fail "porchr handoff: $OUT"
wait_for '[ "$(step_sessions "$F1" | wc -w | tr -d " ")" = 4 ]' || fail "사용자가 넘기면 바로 다음 단계: $(cat "$FD/flow.json")"
F4="$(step_sessions "$F1" | cut -d' ' -f4)"
wait_for '[ "$(turns_of "$F4")" = 1 ]' || fail "넷째 단계가 첫 턴을 연다"
prompts_of flow | tail -1 | grep -q '사용자가 쓴 보고' || fail "사용자가 쓴 보고 그대로: $(prompts_of flow | tail -1)"
prompts_of flow | tail -1 | grep -q 'by the user' || fail "틀에 사용자가 넘겼다고: $(prompts_of flow | tail -1)"
flow_py "$F1" 'assert f["steps"][3]["name"] == "마무리" and f["steps"][2]["handoff"]["by"] == "user", f' || fail "단계 이름은 넘길 때 붙인다: $(cat "$FD/flow.json")"
grep '"dir":"in"' "$TMP/state/sessions/$F4/raw.jsonl" | grep '"type":"user"' | head -1 | grep -q '"by":"user"' || fail "사용자가 넘긴 보고의 보낸 이는 사용자"
pass "흐름: porchr handoff로 사용자가 직접 넘기면 묻지 않고 바로 다음 main (--next로 단계 이름)"

# ⑥-2 흐름 끝내기 (porchr flow end): 흐름 파일에 끝난 시각, flow ls·show에 끝 표시. 끝난 흐름에서는 에이전트가 넘기지 못한다 (묻지 않고
# 거절). --reopen으로 다시 열고, 사용자가 직접 넘겨도 다시 열린다
OUT="$("$BIN" flow end "$F4")" || fail "porchr flow end: $OUT"
flow_py "$F1" 'assert f["endedTs"] > 0, f' || fail "흐름 파일에 끝난 시각: $(cat "$FD/flow.json")"
OUT="$("$BIN" flow ls)"; grep -q "끝남" <<<"$OUT" || fail "flow ls에 끝 표시: $OUT"
OUT="$("$BIN" flow show "$F1")"; grep -q "끝남" <<<"$OUT" || fail "flow show에 끝 표시: $OUT"
script flow.g3.1 '{"calls":[{"name":"flow_handoff","arguments":{"report":"끝난 흐름에서 넘기기"}}],"reply":"넘기지 못했다"}'
"$BIN" prompt "$F4" "넘겨 봐" --wait > /dev/null
mcp_of flow flow_handoff | tail -1 | grep -q '"isError": true' || fail "끝난 흐름에서는 에이전트가 넘기지 못한다: $(mcp_of flow flow_handoff | tail -1)"
mcp_of flow flow_handoff | tail -1 | grep -q 'ended' || fail "거절 까닭에 끝난 흐름: $(mcp_of flow flow_handoff | tail -1)"
"$BIN" events "$F4" | grep -q '"requestId":"porchr-flow-' && fail "끝난 흐름의 넘기기는 묻지 않고 거절한다"
"$BIN" flow end "$F1" --reopen > /dev/null || fail "porchr flow end --reopen"
flow_py "$F1" 'assert "endedTs" not in f, f' || fail "다시 열면 끝난 시각이 없다: $(cat "$FD/flow.json")"
"$BIN" flow end "$F4" > /dev/null || fail "다시 끝낸다"
script flow.g4.0 '{"reply":"다섯째 단계"}'
"$BIN" handoff "$F4" "끝낸 뒤 사용자가 넘긴 보고" > /dev/null || fail "끝난 흐름도 사용자는 넘긴다"
wait_for '[ "$(step_sessions "$F1" | wc -w | tr -d " ")" = 5 ]' || fail "사용자가 넘기면 다시 열리고 다음 단계: $(cat "$FD/flow.json")"
flow_py "$F1" 'assert "endedTs" not in f and f["steps"][4]["name"] == "Step 5", f' || fail "사용자가 넘기면 끝 표시가 없어진다: $(cat "$FD/flow.json")"
pass "흐름: porchr flow end로 끝내면 끝 표시, 에이전트는 넘기지 못한다, --reopen·사용자가 넘기면 다시 열린다"

# ⑦ 문을 끄면(설정 [flow] gate = false) 묻지 않고 넘긴다. 묻지 않는 도구 목록은 문이 켜졌을 때만 flow_handoff를 넣는다
printf "$KO"'[flow]\ngate = false\nmax_steps_without_allow = 2\n' > "$PORCHR_CONFIG"
script flowg.g0.0 '{"calls":[{"name":"flow_handoff","arguments":{"report":"문 없는 보고"}}],"reply":"넘겼다"}'
script flowg.g1.0 '{"calls":[{"name":"flow_handoff","arguments":{"report":"상한 넘어 보고"}}],"reply":"받았다"}'
G1="$("$BIN" new --cwd "$SANDBOX/flowg")"
"$BIN" prompt "$G1" "문 없이" --wait > /dev/null
"$BIN" events "$G1" | grep -q '"requestId":"porchr-flow-' && fail "문을 끄면 묻지 않는다"
wait_for '[ "$(step_sessions "$G1" | wc -w | tr -d " ")" = 2 ]' || fail "문을 끄면 바로 넘긴다"
G2="$(step_sessions "$G1" | cut -d' ' -f2)"
wait_for '[ "$(turns_of "$G2")" = 1 ]' || fail "둘째 단계가 첫 턴을 연다"
prompts_of flowg | sed -n 2p | grep -q 'only up to step 2 (\[flow\] max_steps_without_allow)' || fail "상한에 닿는 단계의 첫 글에 넘기지 말고 보고하라는 줄: $(prompts_of flowg | sed -n 2p)"
mcp_of flowg flow_handoff | sed -n 2p | grep -q '"isError": true' || fail "상한(max_steps_without_allow)에 닿으면 묻지 않고 넘기지 않는다: $(mcp_of flowg flow_handoff)"
mcp_of flowg flow_handoff | sed -n 2p | grep -q 'max_steps_without_allow' || fail "거절 글에 설정 이름: $(mcp_of flowg flow_handoff)"
sleep 0.3
[ "$(step_sessions "$G1" | wc -w | tr -d " ")" = 2 ] || fail "상한에서는 다음 단계가 생기지 않는다: $(step_sessions "$G1")"
# 상한 없음 ("unlimited"): 같은 단계의 에이전트가 이제 묻지 않고 넘긴다 (설정은 넘길 때 읽는다)
printf "$KO"'[flow]\ngate = false\nmax_steps_without_allow = "unlimited"\n' > "$PORCHR_CONFIG"
script flowg.g1.1 '{"calls":[{"name":"flow_handoff","arguments":{"report":"상한 없이 넘기는 보고"}}],"reply":"넘겼다"}'
script flowg.g2.0 '{"reply":"셋째 단계"}'
"$BIN" prompt "$G2" "상한 없이 넘겨" --wait > /dev/null
wait_for '[ "$(step_sessions "$G1" | wc -w | tr -d " ")" = 3 ]' || fail "unlimited면 상한 뒤로도 묻지 않고 넘긴다: $(mcp_of flowg flow_handoff | tail -1)"
G3="$(step_sessions "$G1" | cut -d' ' -f3)"
wait_for '[ "$(turns_of "$G3")" = 1 ]' || fail "셋째 단계가 첫 턴을 연다"
prompts_of flowg | tail -1 | grep -q 'Flow handoff' || fail "마지막 글은 셋째 단계의 첫 글: $(prompts_of flowg | tail -1)"
prompts_of flowg | tail -1 | grep -q 'only up to step' && fail "상한이 없으면 첫 글에 멈추라는 줄이 없다: $(prompts_of flowg | tail -1)"
prompts_of flowg | tail -1 | grep -q 'if work the user asked for is left' || fail "상한이 없으면 남은 일이 있을 때만 넘기라는 줄: $(prompts_of flowg | tail -1)"
allowed_of() { "$BIN" events "$1" | grep '"kind":"agent_launch"' | head -1 | python3 -I -c 'import json,sys; l=json.loads(sys.stdin.readline())["payload"]; print([a for g in l["args"] if g["group"]=="allowed_tools" for a in g["args"]][1])'; }
grep -q "mcp__porchr__flow_handoff" <<<"$(allowed_of "$F1")" || fail "문이 켜져 있으면 flow_handoff는 묻지 않는다 (승인이 곧 답): $(allowed_of "$F1")"
grep -q "mcp__porchr__flow_handoff" <<<"$(allowed_of "$G1")" && fail "문을 끄면 flow_handoff는 사용자의 권한 모드를 따른다: $(allowed_of "$G1")"
pass "흐름: 문을 끄면 묻지 않고 넘긴다 ([flow] max_steps_without_allow 단계까지, unlimited면 상한 없이), 묻지 않는 도구에는 문이 켜졌을 때만 flow_handoff"

# ⑦-1 sub에 백그라운드 작업이 남았으면 넘기기를 거절하고 무엇이 남았는지 알린다. 남겨 두고 넘긴다고 밝히면 넘긴다 (porchr#106)
mkdir -p "$SANDBOX/flowbg/serve"
script flowbg.g0.0 '{"calls":[{"name":"session_spawn","arguments":{"message":"서버를 켜 줘","cwd":"serve"}},{"name":"session_wait","arguments":{"session_ids":["$spawned"]}},{"name":"flow_handoff","arguments":{"report":"서버가 도는 보고"}},{"name":"flow_handoff","arguments":{"report":"서버를 남긴 보고","leave_background_tasks":true}}],"reply":"넘겼다"}'
script flowbg.g1.0 '{"reply":"받았다"}'
script serve.0 '{"tasks":["npm run dev"],"reply":"서버가 돈다"}'
B1="$("$BIN" new --cwd "$SANDBOX/flowbg")"
"$BIN" prompt "$B1" "서버를 켜고 넘겨" --wait > /dev/null
mcp_of flowbg flow_handoff | sed -n 1p | grep -q '"isError": true' || fail "백그라운드 작업이 남았으면 넘기지 않는다: $(mcp_of flowbg flow_handoff)"
mcp_of flowbg flow_handoff | sed -n 1p | grep -q 'npm run dev' || fail "거절 글에 무엇이 남았는지: $(mcp_of flowbg flow_handoff)"
mcp_of flowbg flow_handoff | sed -n 1p | grep -q 'leave_background_tasks' || fail "거절 글에 남겨 두고 넘기는 법: $(mcp_of flowbg flow_handoff)"
mcp_of flowbg flow_handoff | sed -n 2p | grep -q '"isError": false' || fail "남겨 둔다고 밝히면 넘긴다: $(mcp_of flowbg flow_handoff)"
wait_for '[ "$(step_sessions "$B1" | wc -w | tr -d " ")" = 2 ]' || fail "남겨 둔다고 밝힌 넘기기의 다음 단계"
pass "흐름: 백그라운드 작업이 남았으면 넘기기를 거절하고 무엇이 남았는지 알린다, 남겨 둔다고 밝히면 넘긴다 (porchr#106)"

# ⑧ 에이전트가 고르는 모델·effort: sub와 바로 다음 단계만 그 값으로 뜨고(출처 agent_pick), 그다음 단계는 고르지 않았을 때의 값으로 돌아간다.
# 설정의 kind = "sub" 값보다 먼저다. 권한 모드는 고르지 못한다 / 승인 창 제목에 고른 값 / 받지 않는 effort면 만들지 않는다
printf "$KO"'[[defaults]]\nagent = "claude"\nkind = "sub"\nmodel = "sonnet"\neffort = "medium"\n' > "$PORCHR_CONFIG"
mkdir -p "$SANDBOX/pick/s1" "$SANDBOX/pick/s2" "$SANDBOX/pick/s3"
spec_of() { echo "$(meta_of "$1" model):$(meta_of "$1" modelOrigin):$(meta_of "$1" effort):$(meta_of "$1" effortOrigin)"; }
script pick.g0.0 '{"calls":[{"name":"session_spawn","arguments":{"message":"하나","cwd":"s1","model":"haiku","effort":"low"}},{"name":"session_wait","arguments":{"session_ids":["$spawned"]}},{"name":"session_spawn","arguments":{"message":"둘","cwd":"s2"}},{"name":"session_wait","arguments":{"session_ids":["$spawned"]}},{"name":"session_spawn","arguments":{"message":"셋","cwd":"s3","effort":"turbo"}}],"reply":"띄웠다"}'
script pick.g0.1 '{"calls":[{"name":"flow_handoff","arguments":{"report":"가벼운 단계로","next_model":"haiku","next_effort":"low"}}],"reply":"넘겼다"}'
script pick.g1.0 '{"calls":[{"name":"flow_handoff","arguments":{"report":"고르지 않고"}}],"reply":"넘겼다"}'
script pick.g2.0 '{"reply":"셋째"}'
K1="$("$BIN" new --cwd "$SANDBOX/pick" --model opus --effort high)"
"$BIN" prompt "$K1" "sub를 띄워" --wait > /dev/null
[ "$(spec_of "$(sub_in "$K1" s1)")" = "haiku:agent_pick:low:agent_pick" ] || fail "에이전트가 고른 모델·effort로 sub: $(spec_of "$(sub_in "$K1" s1)") $(mcp_of pick session_spawn)"
mcp_of pick session_spawn | sed -n 1p | grep -q 'model: haiku, effort: low' || fail "도구 결과에 뜬 모델·effort: $(mcp_of pick session_spawn)"
[ "$(spec_of "$(sub_in "$K1" s2)")" = "sonnet:config:medium:config" ] || fail "고르지 않으면 설정의 sub 값: $(spec_of "$(sub_in "$K1" s2)")"
mcp_of pick session_spawn | sed -n 3p | grep -q '"isError": true' || fail "받지 않는 effort는 도구 오류: $(mcp_of pick session_spawn)"
[ -z "$(sub_in "$K1" s3)" ] || fail "받지 않는 effort면 sub를 만들지 않는다"
OUT="$("$BIN" spec "$(sub_in "$K1" s1)")"; grep -q 'haiku (에이전트가 고름)' <<<"$OUT" || fail "porchr spec에 고른 이: $OUT"
"$BIN" prompt "$K1" "넘겨" --wait > /dev/null &
P=$!
wait_state "$K1" awaiting_permission || fail "넘기기 승인 대기"
OUT="$("$BIN" events "$K1" | grep '"kind":"permission_request"' | tail -1)"; grep -q 'haiku · effort low' <<<"$OUT" || fail "승인 창 제목에 고른 모델·effort: $OUT"
answer allow "$K1" || fail "승인"
wait "$P"
wait_for '[ "$(step_sessions "$K1" | wc -w | tr -d " ")" = 2 ]' || fail "둘째 단계"
K2="$(step_sessions "$K1" | cut -d' ' -f2)"
[ "$(spec_of "$K2")" = "haiku:agent_pick:low:agent_pick" ] || fail "고른 값으로 다음 단계: $(spec_of "$K2")"
wait_state "$K2" awaiting_permission || fail "둘째 단계의 넘기기 승인 대기"
answer allow "$K2" || fail "둘째 승인"
wait_for '[ "$(step_sessions "$K1" | wc -w | tr -d " ")" = 3 ]' || fail "셋째 단계"
K3="$(step_sessions "$K1" | cut -d' ' -f3)"
[ "$(spec_of "$K3")" = "opus:session:high:session" ] || fail "고른 값은 한 단계만, 그다음은 고르기 전의 값: $(spec_of "$K3")"
wait_for '[ "$(turns_of "$K3")" = 1 ]' || fail "셋째 단계가 첫 턴을 연다"
pass "에이전트가 고르는 모델·effort: sub와 바로 다음 단계만, 설정의 기본값보다 먼저, 출처 agent_pick, 승인 창 제목"
printf "$KO" > "$PORCHR_CONFIG"
"$BIN" stop > /dev/null
unset PORCHR_FAKE_SCRIPT_DIR PORCHR_FAKE_PROMPT_LOG PORCHR_FAKE_MCP_LOG

# 사용량 한도 자동 이어 가기 (porchr#1): 가짜 claude가 처음 몇 턴을 한도로 끝낸다 (PORCHR_FAKE_LIMIT) → 코어가 한도가
# 풀리길 기다렸다가 Claude Code 터미널과 같은 글로 이어 간다 (보낸 이 porchr). 잇달아 3번까지, 24시간 넘게 남으면 기다리지 않는다,
# 사용자 글·취소·코어 다시 띄우기는 기다리기를 그만두게 한다, porchr 설정·Claude Code 설정으로 끈다
"$BIN" stop > /dev/null
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl" PORCHR_TEST_AUTO_CONTINUE_DELAY_MS=300
CONT="Your claude.ai usage limit has reset. Continue the task you were working on when the limit was reached; do not repeat work that is already complete."
autos() { "$BIN" events "$1" | python3 -I -c 'import json,sys
print(" ".join(e["payload"]["state"] + (":" + e["payload"]["reason"] if e["payload"].get("reason") else "") for e in map(json.loads, sys.stdin) if e["kind"] == "auto_continue"))'; }
# ① 한도 → 기다리기 → 한도가 풀리면 이어 간다 (한 번)
export PORCHR_FAKE_LIMIT='{"times": 1, "resets_in": 1}'
L1="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$L1" "긴 작업" --wait > /dev/null
[ "$(autos "$L1")" = "waiting" ] || fail "한도로 끝난 턴 뒤 기다린다: $(autos "$L1")"
wait_for '[ "$(turns_of "$L1")" = 2 ]' || fail "한도가 풀리면 porchr가 턴을 연다: $(autos "$L1")"
wait_state "$L1" idle || fail "이어 간 턴이 끝난다"
[ "$(autos "$L1")" = "waiting continued" ] || fail "기다리기 → 이어 갔다: $(autos "$L1")"
[ "$(turn_of "$L1")" = "user - end_turn" ] || fail "이어 간 턴은 한도로 멈춘 턴을 연 것(사용자) 그대로: $(turn_of "$L1")"
"$BIN" events "$L1" > "$TMP/limit1.jsonl"
python3 -I - "$TMP/limit1.jsonl" "$CONT" <<'PY' || fail "자동 이어 가기 이벤트: $(grep auto_continue "$TMP/limit1.jsonl")"
import json, sys, time
evs = [json.loads(l) for l in open(sys.argv[1])]
kinds = [e["kind"] for e in evs]
w, c = [e["payload"] for e in evs if e["kind"] == "auto_continue"]
assert w["attempt"] == 1 and w["maxAttempts"] == 3 and w["limitType"] == "five_hour", w
assert abs(w["resetsAt"] - time.time()) < 60 and w["continueAt"] >= w["resetsAt"] * 1000, w
assert c["text"] == sys.argv[2] and c["attempt"] == 1, c
# 이어 가는 글은 사용자 글로 남지 않는다: 사용자 글은 처음 하나, 둘째 턴은 auto_continue(continued)로 연다
assert kinds.count("user_message_chunk") == 1, kinds
ends = [i for i, k in enumerate(kinds) if k == "turn_ended"]
ci = next(i for i, e in enumerate(evs) if e["kind"] == "auto_continue" and e["payload"]["state"] == "continued")
wi = next(i for i, e in enumerate(evs) if e["kind"] == "auto_continue" and e["payload"]["state"] == "waiting")
assert ends[0] < wi < ci < ends[1], (kinds, ends, wi, ci)
assert evs[ends[0]]["payload"]["isError"] and not evs[ends[1]]["payload"]["isError"], evs
# 한도 안내 글(Claude Code가 낸 것)은 그대로 보인다
assert any(e["kind"] == "agent_message_chunk" and "You've hit your limit" in e["payload"]["content"]["text"] for e in evs)
PY
grep '"dir":"in"' "$TMP/state/sessions/$L1/raw.jsonl" | grep '"type":"user"' | tail -1 | grep -F "$CONT" | grep -q '"by":"porchr"' || fail "원본: 이어 가는 글은 porchr가 보냈다: $(grep '"dir":"in"' "$TMP/state/sessions/$L1/raw.jsonl" | grep '"type":"user"' | tail -1)"
"$BIN" events "$L1" --text | grep -F "[자동 이어 가기] 사용량 한도가 풀렸다 · 자동으로 이어 간다 (1/3), porchr가 보낸 글: $CONT" > /dev/null || fail "글 모드: $("$BIN" events "$L1" --text | grep '자동')"
pass "자동 이어 가기: 한도 → 기다리기 → 풀리면 Claude Code와 같은 글로 이어 간다 (보낸 이 porchr, 사용자 글로 남지 않는다)"
# ② 잇달아 3번 이어 가면 멈춘다
"$BIN" stop > /dev/null
export PORCHR_FAKE_LIMIT='{"times": 9, "resets_in": 0}'
L2="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$L2" "또 긴 작업" --wait > /dev/null
wait_for '[ "$(autos "$L2" | wc -w | tr -d " ")" = 7 ]' || fail "세 번 이어 가고 멈춘다: $(autos "$L2")"
[ "$(autos "$L2")" = "waiting continued waiting continued waiting continued stopped:max_attempts" ] || fail "상한: $(autos "$L2")"
wait_state "$L2" idle || fail "멈춘 뒤 쉰다"
# 사용자가 글을 보내면 다시 센다: 그 턴도 한도면 다시 1번째부터
"$BIN" prompt "$L2" "계속해" --wait > /dev/null
python3 -I -c 'import json,sys; a=[e["payload"] for e in map(json.loads, sys.stdin) if e["kind"]=="auto_continue"]; assert a[7]["state"]=="waiting" and a[7]["attempt"]==1, a[7:]' <<<"$("$BIN" events "$L2")" || fail "사용자 글 뒤 다시 센다: $(autos "$L2")"
"$BIN" events "$L2" --text > "$TMP/limit2.txt"
grep -q "이어 가지 않는다: 잇달아 3번 이어 갔다" "$TMP/limit2.txt" || fail "글 모드 상한: $(grep '자동' "$TMP/limit2.txt")"
pass "자동 이어 가기: 잇달아 세 번 이어 가면 멈춘다"
# ③ 사용자 글이 먼저 가면 기다리기를 그만두고(다시 센다), 취소, 코어를 다시 띄우면 되살리지 않는다 (이어 갈 시각을 멀리 둔다)
"$BIN" stop > /dev/null
export PORCHR_TEST_AUTO_CONTINUE_DELAY_MS=600000 PORCHR_FAKE_LIMIT='{"times": 3, "resets_in": 1}'
L3="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$L3" "작업" --wait > /dev/null
[ "$(autos "$L3")" = "waiting" ] || fail "기다린다: $(autos "$L3")"
"$BIN" prompt "$L3" "다른 것부터" --wait > /dev/null
python3 -I -c 'import json,sys; k=[json.loads(l) for l in sys.stdin]; i=[x for x,e in enumerate(k) if e["kind"]=="auto_continue" and e["payload"].get("reason")=="prompted"]; u=[x for x,e in enumerate(k) if e["kind"]=="user_message_chunk"]; assert len(i)==1 and u[0] < i[0] < u[1], (i,u)' <<<"$("$BIN" events "$L3")" || fail "사용자 글 앞에 기다리기를 그만둔다: $(autos "$L3")"
[ "$(autos "$L3")" = "waiting stopped:prompted waiting" ] || fail "그 턴도 한도면 다시 기다린다: $(autos "$L3")"
"$BIN" cancel "$L3" > /dev/null || fail "기다리는 동안 cancel은 기다리기를 취소한다"
[ "$(autos "$L3")" = "waiting stopped:prompted waiting stopped:cancelled" ] || fail "취소: $(autos "$L3")"
"$BIN" cancel "$L3" > /dev/null 2>&1 && fail "기다리기도 턴도 없으면 cancel은 실패한다"
"$BIN" prompt "$L3" "한 번 더" --wait > /dev/null
[ "$(autos "$L3" | awk '{print $NF}')" = "waiting" ] || fail "다시 기다린다: $(autos "$L3")"
"$BIN" stop > /dev/null
"$BIN" ls > /dev/null
[ "$(autos "$L3" | awk '{print $NF}')" = "stopped:core_restarted" ] || fail "코어가 다시 뜨면 기다리기를 되살리지 않는다: $(autos "$L3")"
pass "자동 이어 가기: 사용자 글이 먼저 가면 그만둔다, cancel로 취소, 코어를 다시 띄우면 되살리지 않는다"
# ④ 24시간 넘게 남은 한도는 기다리지 않는다
"$BIN" stop > /dev/null
export PORCHR_FAKE_LIMIT='{"times": 1, "resets_in": 172800, "type": "seven_day"}'
L4="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$L4" "작업" --wait > /dev/null
[ "$(autos "$L4")" = "stopped:too_far" ] || fail "24시간 넘게 남은 한도: $(autos "$L4")"
pass "자동 이어 가기: 24시간 넘게 남은 한도는 기다리지 않는다"
# ⑥ 기다리는 동안 claude 프로세스가 끝났다: 이어 갈 때 다시 띄운다 (이어가기로. 기다리는 스레드에서 띄우면 tokio 밖이었다)
"$BIN" stop > /dev/null
export PORCHR_TEST_AUTO_CONTINUE_DELAY_MS=300 PORCHR_FAKE_LIMIT='{"times": 1, "resets_in": 1, "exit": true, "once_file": "'"$TMP"'/limit-once"}'
L8="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$L8" "작업" --wait > /dev/null || true
wait_for '[ "$(turns_of "$L8")" = 2 ]' || fail "끝난 프로세스를 다시 띄워 이어 간다: $(autos "$L8") $(grep "$L8" "$TMP/state/logs/core.log" | tail -3)"
wait_state "$L8" idle || fail "다시 띄워 이어 간 턴이 끝난다"
[ "$(autos "$L8")" = "waiting continued" ] || fail "다시 띄워 이어 간다: $(autos "$L8")"
[ "$(grep -c "세션 $L8: claude 시작" "$TMP/state/logs/core.log")" = 2 ] || fail "claude를 다시 띄웠다 (이어가기): $(grep "$L8" "$TMP/state/logs/core.log")"
grep -q "panicked" "$TMP/state/logs/core.log" && fail "코어가 패닉하면 안 된다: $(grep -A3 panicked "$TMP/state/logs/core.log" | head -5)"
pass "자동 이어 가기: 기다리는 동안 claude가 끝났으면 다시 띄워 이어 간다"
# ⑦ 기다리는 동안 프로세스를 닫으면(session.close) 취소
"$BIN" stop > /dev/null
export PORCHR_TEST_AUTO_CONTINUE_DELAY_MS=600000 PORCHR_FAKE_LIMIT='{"times": 1, "resets_in": 1}'
L9="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$L9" "작업" --wait > /dev/null
[ "$(autos "$L9")" = "waiting" ] || fail "기다린다 (닫기): $(autos "$L9")"
"$BIN" close "$L9" > /dev/null
[ "$(autos "$L9")" = "waiting stopped:cancelled" ] || fail "닫으면 기다리기를 취소한다: $(autos "$L9")"
pass "자동 이어 가기: 기다리는 동안 프로세스를 닫으면 취소"
# ⑧ 한도로 끝난 턴 뒤 에이전트가 스스로 연 턴 (porchr#45): 모델을 부르지 않고(num_turns 0) 오류 없이 끝나면 기다리기를 그대로 잇는다
# (그 턴 동안 이어 갈 시각이 오면 턴 끝까지 미뤘다가 바로). 모델을 불렀으면(num_turns 1) 그만둔다 (agent_started). 기록에 그만둠과
# 기다리기가 번갈아 남지 않는다
"$BIN" stop > /dev/null
export PORCHR_TEST_AUTO_CONTINUE_DELAY_MS=1500 PORCHR_FAKE_LIMIT='{"times": 1, "resets_in": 0, "self_turn": {"num_turns": 0}}'
LA="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$LA" "작업" --wait > /dev/null
wait_for '[ "$(turns_of "$LA")" = 3 ]' || fail "스스로 연 빈 턴 뒤에도 한도가 풀리면 이어 간다: $(autos "$LA") 턴 $(turns_of "$LA")"
wait_state "$LA" idle || fail "이어 간 턴이 끝난다"
[ "$(autos "$LA")" = "waiting continued" ] || fail "스스로 연 빈 턴은 기다리기를 끄지 않는다: $(autos "$LA")"
[ "$(turn_of "$LA")" = "user - end_turn" ] || fail "사이에 에이전트가 스스로 연 턴이 있어도 이어 간 턴은 멈춘 턴을 연 것(사용자): $(turn_of "$LA")"
"$BIN" stop > /dev/null
export PORCHR_TEST_AUTO_CONTINUE_DELAY_MS=300 PORCHR_FAKE_LIMIT='{"times": 1, "resets_in": 0, "self_turn": {"num_turns": 0, "sleep": 1.2}}'
LB="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$LB" "작업" --wait > /dev/null
wait_for '[ "$(turns_of "$LB")" = 3 ]' || fail "스스로 연 턴 동안 온 이어 갈 시각은 그 턴 끝에: $(autos "$LB") 턴 $(turns_of "$LB")"
wait_state "$LB" idle || fail "미뤘다 이어 간 턴이 끝난다"
[ "$(autos "$LB")" = "waiting continued" ] || fail "미뤘다 이어 간다: $(autos "$LB")"
"$BIN" stop > /dev/null
export PORCHR_TEST_AUTO_CONTINUE_DELAY_MS=1500 PORCHR_FAKE_LIMIT='{"times": 1, "resets_in": 0, "self_turn": {"num_turns": 1}}'
LC="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$LC" "작업" --wait > /dev/null
wait_for '[ "$(turns_of "$LC")" = 2 ]' || fail "스스로 연 턴: $(autos "$LC")"
wait_state "$LC" idle || fail "스스로 연 턴이 끝난다"
sleep 2
[ "$(turns_of "$LC")" = 2 ] || fail "모델을 부른 턴 뒤에는 이어 가지 않는다: $(autos "$LC") 턴 $(turns_of "$LC")"
[ "$(autos "$LC")" = "waiting stopped:agent_started" ] || fail "모델을 부른 스스로 연 턴은 기다리기를 그만둔다: $(autos "$LC")"
[ "$(turn_of "$LC" | cut -d' ' -f1-2)" = "agent -" ] || fail "에이전트가 스스로 연 턴: $(turn_of "$LC")"
# 기다리는 동안 에이전트가 스스로 연 턴도 한도로 끝났다: 하던 일은 사용자 턴의 것이라 이어 간 턴도 사용자가 연 턴
"$BIN" stop > /dev/null
export PORCHR_TEST_AUTO_CONTINUE_DELAY_MS=300 PORCHR_FAKE_LIMIT='{"times": 1, "resets_in": 1, "self_turn": {"limited": {"resets_in": 1}}}'
LD="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$LD" "작업" --wait > /dev/null
wait_for '[ "$(turns_of "$LD")" = 3 ]' || fail "스스로 연 턴도 한도로 끝나도 풀리면 이어 간다: $(autos "$LD") 턴 $(turns_of "$LD")"
wait_state "$LD" idle || fail "이어 간 턴이 끝난다"
[ "$(turn_of "$LD")" = "user - end_turn" ] || fail "스스로 연 턴도 한도로 끝났을 때 이어 간 턴은 멈춘 사용자 턴을 연 것 그대로: $(turn_of "$LD") / $(autos "$LD")"
pass "자동 이어 가기: 스스로 연 턴이 모델을 부르지 않고 끝나면 기다리기를 잇는다, 부르면 그만둔다 (porchr#45)"
export PORCHR_TEST_AUTO_CONTINUE_DELAY_MS=600000
# ⑤ 끄기: porchr 설정이 먼저, 없으면 Claude Code 설정 autoContinueAtUsageLimit (프로젝트 파일의 false도 끈다)
"$BIN" stop > /dev/null
export PORCHR_FAKE_LIMIT='{"times": 1, "resets_in": 1, "settings": {"autoContinueAtUsageLimit": false}}'
L5="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$L5" "작업" --wait > /dev/null
sleep 0.3
[ -z "$(autos "$L5")" ] || fail "Claude Code 설정이 끄면 기다리지 않는다: $(autos "$L5")"
printf "$KO"'[claude]\nauto_continue_at_usage_limit = true\n' > "$PORCHR_CONFIG"
"$BIN" stop > /dev/null
L6="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$L6" "작업" --wait > /dev/null
[ "$(autos "$L6")" = "waiting" ] || fail "porchr 설정이 Claude Code 설정보다 먼저: $(autos "$L6")"
printf "$KO"'[claude]\nauto_continue_at_usage_limit = false\n' > "$PORCHR_CONFIG"
"$BIN" stop > /dev/null
export PORCHR_FAKE_LIMIT='{"times": 1, "resets_in": 1}'
L7="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$L7" "작업" --wait > /dev/null
sleep 0.3
[ -z "$(autos "$L7")" ] || fail "porchr 설정으로 끈다: $(autos "$L7")"
printf "$KO" > "$PORCHR_CONFIG"
"$BIN" stop > /dev/null
unset PORCHR_FAKE_LIMIT PORCHR_TEST_AUTO_CONTINUE_DELAY_MS
pass "자동 이어 가기: [claude] auto_continue_at_usage_limit > Claude Code autoContinueAtUsageLimit > 켬"
# 세션 목록의 백그라운드 작업 수·대화 압축 횟수: 턴이 끝나도 남은 작업 수(다 끝나면 0), 압축 줄 수 (코어를 다시 띄워도 그대로)
info_of() { rpc session.list '{}' | python3 -I -c 'import json,sys; print(next(i for i in json.load(sys.stdin) if i["sessionId"]==sys.argv[1]).get(sys.argv[2], 0))' "$1" "$2"; }
FIX_BEFORE="$PORCHR_FAKE_FIXTURE"
# 가짜 claude의 녹화는 코어가 뜰 때의 환경에서 온다: 바꿀 때마다 코어를 내린다
"$BIN" stop > /dev/null
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/background_tasks.jsonl"
BGT="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$BGT" "빌드는 백그라운드로 돌리고, 서브에이전트에게 diff 검토를 맡겨줘" --wait > /dev/null
wait_state "$BGT" idle || fail "백그라운드 작업: 첫 턴이 끝난다"
[ "$(info_of "$BGT" backgroundTaskCount)" = 2 ] || fail "턴이 끝나도 남은 백그라운드 작업 수: $(info_of "$BGT" backgroundTaskCount)"
"$BIN" prompt "$BGT" "끝났어?" --wait > /dev/null
wait_state "$BGT" idle || fail "백그라운드 작업: 둘째 턴이 끝난다"
[ "$(info_of "$BGT" backgroundTaskCount)" = 0 ] || fail "다 끝나면 0: $(info_of "$BGT" backgroundTaskCount)"
"$BIN" stop > /dev/null
# 압축 줄은 각본 턴으로 (녹화의 /compact 턴에는 로컬 명령 출력의 되돌림이 있어 아래 "되돌림이 출력이 되지 않는다" 검사와 섞인다)
export PORCHR_FAKE_FIXTURE="$FIX_BEFORE" PORCHR_FAKE_SCRIPT_DIR="$TMP/script-compact"
mkdir -p "$PORCHR_FAKE_SCRIPT_DIR" "$SANDBOX/compact"
COMPACT='{"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"manual","pre_tokens":24514}}'
printf '%s' '{"lines":['"$COMPACT"'],"reply":"압축했다"}' > "$PORCHR_FAKE_SCRIPT_DIR/compact.1.json"
printf '%s' '{"reply":"그냥 답"}' > "$PORCHR_FAKE_SCRIPT_DIR/compact.0.json"
printf '%s' '{"lines":['"$COMPACT"'],"reply":"또 압축했다"}' > "$PORCHR_FAKE_SCRIPT_DIR/compact.2.json"
CMP="$("$BIN" new --cwd "$SANDBOX/compact")"
for q in "질문" /compact "자동 압축이 되는 긴 턴"; do "$BIN" prompt "$CMP" "$q" --wait > /dev/null; done
[ "$(info_of "$CMP" compactions)" = 2 ] || fail "압축 횟수: $(info_of "$CMP" compactions)"
"$BIN" stop > /dev/null
"$BIN" ls > /dev/null
[ "$(info_of "$CMP" compactions)" = 2 ] || fail "코어를 다시 띄워도 압축 횟수가 그대로: $(info_of "$CMP" compactions)"
"$BIN" stop > /dev/null
unset PORCHR_FAKE_SCRIPT_DIR
pass "세션 목록: 턴이 끝나도 남은 백그라운드 작업 수(다 끝나면 0), 대화 압축 횟수 (다시 띄워도 그대로)"

# Claude Code 자체의 세션끼리 메시지: porchr는 claude를 --replay-user-messages로 띄운다.
# 가짜 claude는 진짜처럼 받은 user 메시지·권한 답을 되돌린다 → porchr가 보낸 것의 되돌림은 이벤트가 되지 않는다 (위 시험이 모두 그 위에서 돈다).
# PORCHR_FAKE_PEER면 첫 턴 뒤 다른 Claude 세션의 글로 스스로 턴을 연다 → 받은 글이 agent_output(peer_message)으로 그 턴 맨 앞에
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl"
export PORCHR_FAKE_PEER='{"name":"alpha-proj-92","body":"ping from alpha\n둘째 줄","reply":"pong을 보냈다"}'
SIDP="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$SIDP" "첫 질문" --wait > /dev/null
ends_of() { "$BIN" events "$1" | grep -c '"kind":"turn_ended"' || true; }
wait_for '[ "$(ends_of "$SIDP")" = 2 ]' || fail "받은 글로 스스로 연 턴도 끝난다: $(ends_of "$SIDP")"
wait_state "$SIDP" idle || fail "받은 글 턴 뒤 쉰다"
"$BIN" events "$SIDP" > "$TMP/peer.jsonl"
python3 -I - "$TMP/peer.jsonl" <<'PY' || fail "받은 글 줄: $(head -c 4000 "$TMP/peer.jsonl")"
import json, sys
evs = [json.loads(l) for l in open(sys.argv[1])]
kinds = [e["kind"] for e in evs]
outs = [(i, e["payload"]) for i, e in enumerate(evs) if e["kind"] == "agent_output"]
peer = [(i, o) for i, o in outs if o["kind"] == "peer_message"]
assert len(peer) == 1, outs
i, o = peer[0]
assert o["text"] == "ping from alpha\n둘째 줄", o
assert o["source"] == "user", o
assert o["_meta"]["porchr"]["peer"] == {"cli": "Claude Code", "name": "alpha-proj-92", "from": "uds:/tmp/cc-socks/4242.sock"}, o["_meta"]
assert "<cross-session-message" in o["raw"]["message"]["content"], "CLI가 모델에 준 글 전부는 raw에 그대로"
# 받은 글은 둘째 턴의 맨 앞(에이전트 글보다 먼저), 첫 턴 끝 뒤
first_end = kinds.index("turn_ended")
assert first_end < i < max(j for j, k in enumerate(kinds) if k == "turn_ended"), kinds
assert kinds.index("agent_message_chunk", i) > i
# porchr가 보낸 질문의 되돌림은 겹치지 않는다 (이름표가 아니라 원래 줄로 본다): 되돌림에서 나온 출력은 받은 글뿐,
# 보낸 질문의 글이 든 출력은 없다
assert [o["kind"] for _, o in outs if isinstance(o["raw"], dict) and o["raw"].get("isReplay")] == ["peer_message"], outs
assert not [o for _, o in outs if "첫 질문" in (o.get("text") or "")], outs
assert kinds.count("user_message_chunk") == 1, kinds
# command_lifecycle(started·completed)은 상태 신호: 원본에만 남고 출력이 되지 않는다
assert not [o for _, o in outs if o["source"] == "command_lifecycle"], outs
PY
[ "$(grep -c '"type": *"command_lifecycle"' "$TMP/state/sessions/$SIDP/raw.jsonl" || true)" = 2 ] || fail "command_lifecycle은 원본에 그대로 둘"
"$BIN" events "$SIDP" --text > "$TMP/peer.txt"
grep -q "\[Claude Code 세션 alpha-proj-92가 보낸 글\] ping from alpha" "$TMP/peer.txt" || fail "글 모드: 받은 글: $(cat "$TMP/peer.txt")"
raw_replays="$(grep -c '"isReplay": *true' "$TMP/state/sessions/$SIDP/raw.jsonl" || true)"
[ "$raw_replays" = 2 ] || fail "원본에는 되돌림 둘(보낸 질문, 받은 글)이 그대로: $raw_replays"
"$BIN" search "ping from alpha" > "$TMP/peer-search.txt" 2>&1 || true
grep -q "${SIDP:0:8}" "$TMP/peer-search.txt" || fail "받은 글이 찾힌다: $(cat "$TMP/peer-search.txt")"
"$BIN" stop > /dev/null
unset PORCHR_FAKE_PEER
pass "Claude Code 세션끼리 메시지: --replay-user-messages, 보낸 질문의 되돌림은 겹치지 않고, 받은 글이 그 턴 맨 앞에 peer_message로·글 모드·검색"
# 위 모든 시험(우편함·흐름·/clear·권한·질문·effort …)의 세션을 통틀어: 가짜 claude가 되돌린 porchr의 글은 출력이 되지 않았다
python3 -I - "$TMP" <<'PY' || fail "porchr가 보낸 글의 되돌림이 출력으로 보였다"
import glob, json, sys
leaks, seen = [], 0
for p in glob.glob(sys.argv[1] + "/**/sessions/*/events.jsonl", recursive=True):
    for l in open(p):
        e = json.loads(l)
        if e["kind"] != "agent_output":
            continue
        o = e["payload"]
        if isinstance(o["raw"], dict) and o["raw"].get("isReplay"):
            seen += 1
            if o["kind"] != "peer_message":
                leaks.append((p, (o.get("text") or "")[:80]))
assert seen >= 1 and not leaks, (seen, leaks[:5])
PY
pass "모든 시험 세션에서 porchr가 보낸 글(질문·우편함 글·흐름 보고)의 되돌림은 출력이 되지 않는다"

# 제어 요청 넷 (Claude Code 2.1.323 모양): 입력창 @ 후보(session.file_suggestions), 권한 모드 바꾸기(session.permission_mode.set,
# Shift+Tab), 세션 이름 = CLI 제목(generate_session_title, 첫 질문의 턴 끝에 한 번), 이름 알리기(rename_session). 가짜 claude가 진짜 모양으로 답한다
"$BIN" stop > /dev/null
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl" PORCHR_FAKE_CONTROL_LOG="$TMP/control.log" PORCHR_FAKE_NAME_DIR="$TMP/names" PORCHR_FAKE_TITLES=1 PORCHR_FAKE_ARGV_LOG="$TMP/argv-ub.log"
mkdir -p "$TMP/names"
FILES="$TMP/files"; mkdir -p "$FILES/src/core" "$FILES/docs" "$FILES/.secret"
git -C "$FILES" init -q
printf 'ignored.log\n' > "$FILES/.gitignore"
touch "$FILES/src/main.rs" "$FILES/src/core/mod1.rs" "$FILES/README.md" "$FILES/ignored.log" "$FILES/.secret/key" "$FILES/docs/Main-guide.md"
# hello(e2e)를 한 연결로: 원본 in 줄의 client가 e2e
rpcu() {
  python3 -I - "$PORCHR_SOCKET" "$1" "$2" <<'PY'
import json, socket, sys
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.settimeout(30)
for i, (m, p) in enumerate([("core.hello", {"client": "e2e", "version": "0", "protocol": 1}), (sys.argv[2], json.loads(sys.argv[3]))], 1):
    s.sendall((json.dumps({"jsonrpc": "2.0", "id": i, "method": m, "params": p}) + "\n").encode())
buf = b""
while True:
    buf += s.recv(65536)
    while b"\n" in buf:
        line, buf = buf.split(b"\n", 1)
        m = json.loads(line)
        if m.get("id") == 2:
            print(json.dumps(m.get("result", m.get("error")), ensure_ascii=False))
            sys.exit(0 if "result" in m else 1)
PY
}
# 그 세션(대화 id)에 가짜 claude가 받은 제어 요청 (띄울 때 늘 보내는 셋은 빼고)
controls() { python3 -I -c 'import json,sys; print(" ".join(r["subtype"] for r in map(json.loads,open(sys.argv[1])) if r["session"]==sys.argv[2] and r["subtype"] not in ("initialize","mcp_status","get_settings","get_context_usage","get_usage")))' "$TMP/control.log" "$1" 2>/dev/null || true; }
# 원본의 in 줄 중 그 제어 요청: "by client 요청" 줄마다
raw_controls() { python3 -I - "$TMP/state/sessions/$1/raw.jsonl" "$2" <<'PY'
import json, sys
for l in open(sys.argv[1]):
    r = json.loads(l)
    m = r.get("msg") or {}
    if r.get("dir") == "in" and isinstance(m, dict) and m.get("type") == "control_request" and m["request"].get("subtype") == sys.argv[2]:
        print(r.get("by"), r.get("client"), json.dumps({k: v for k, v in m["request"].items() if k != "subtype"}, ensure_ascii=False))
PY
}
# JSON 값으로 같은가 (키 차례는 보지 않는다)
same() { python3 -I -c 'import json,sys; sys.exit(0 if json.loads(sys.argv[1])==json.loads(sys.argv[2]) else 1)' "$1" "$2"; }
touch "$TMP/argv-ub.log"
launches() { wc -l < "$TMP/argv-ub.log" | tr -d ' '; }
title_of() { python3 -I -c 'import json,sys; [print(s.get("title",""), s.get("titleSource","")) for s in json.loads(sys.argv[1]) if s["sessionId"]==sys.argv[2]]' "$(rpc session.list '{}')" "$1"; }

# 프로세스가 없으면 코어가 세션 폴더에서 찾는다 (claude를 띄우지 않는다): .gitignore를 따르고 숨은 것은 빼고, 빈 query면 맨 위
SF="$("$BIN" new --cwd "$FILES")"
L0="$(launches)"
R="$(rpc session.file_suggestions "{\"sessionId\":\"$SF\",\"query\":\"\"}")" || fail "session.file_suggestions: $R"
python3 -I -c 'import json,sys; r=json.loads(sys.argv[1]); p={s["path"] for s in r["suggestions"]}; assert r["source"]=="folder" and p=={"README.md","docs/","src/"}, r' "$R" || fail "빈 query는 폴더 맨 위 (숨은 것·.gitignore 빼고, 폴더는 끝 /): $R"
R="$(rpc session.file_suggestions "{\"sessionId\":\"${SF:0:8}\",\"query\":\"MAIN\"}")" || fail "session.file_suggestions: $R"
python3 -I -c 'import json,sys; r=json.loads(sys.argv[1]); p=[s["path"] for s in r["suggestions"]]; assert r["source"]=="folder" and set(p)=={"src/main.rs","docs/Main-guide.md"}, r' "$R" || fail "query는 대소문자 없이 경로에 맞춘다: $R"
R="$(rpc session.file_suggestions "{\"sessionId\":\"$SF\",\"query\":\"docs/\"}")" || fail "session.file_suggestions: $R"
python3 -I -c 'import json,os,sys; r=json.loads(sys.argv[1]); assert r=={"suggestions": [{"path": "docs/Main-guide.md"}], "source": "folder", "cwd": os.path.realpath(sys.argv[2])}, r' "$R" "$FILES" \
  || fail "물은 폴더 자신은 뺀다, 기준 폴더(cwd)는 세션 폴더: $R"
[ "$(launches)" = "$L0" ] || fail "폴더 후보는 claude를 띄우지 않는다"
pass "session.file_suggestions: 프로세스가 없으면 폴더에서 (.gitignore·숨은 것 빼고, 띄우지 않는다)"

# 세션 폴더 밖 (porchr#61): ../는 세션 폴더 기준, /는 루트, 한 단계씩. 넣을 글(path)은 절대 경로, 보일 글(label)은 물은 모양
mkdir -p "$TMP/at-root/proj/src" "$TMP/at-root/other/inner" "$TMP/at-root/.hidden"
touch "$TMP/at-root/proj/src/a.rs" "$TMP/at-root/other/x.md"
AT_REAL="$(python3 -I -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$TMP/at-root")"
SO="$("$BIN" new --cwd "$TMP/at-root/proj")"
R="$(rpc session.file_suggestions "{\"sessionId\":\"$SO\",\"query\":\"../\"}")" || fail "../ 후보: $R"
same "$R" "{\"suggestions\": [{\"path\": \"$AT_REAL/other/\", \"label\": \"../other/\"}, {\"path\": \"$AT_REAL/proj/\", \"label\": \"../proj/\"}], \"source\": \"folder\", \"cwd\": \"$AT_REAL/proj\"}" \
  || fail "../는 세션 폴더의 부모 한 단계 (숨은 것 빼고, 절대 경로로 넣는다): $R"
R="$(rpc session.file_suggestions "{\"sessionId\":\"$SO\",\"query\":\"../other/X\"}")" || fail "../other/X 후보: $R"
same "$R" "{\"suggestions\": [{\"path\": \"$AT_REAL/other/x.md\", \"label\": \"../other/x.md\"}], \"source\": \"folder\", \"cwd\": \"$AT_REAL/proj\"}" || fail "그 폴더 안 이름을 거른다: $R"
R="$(rpc session.file_suggestions "{\"sessionId\":\"$SO\",\"query\":\"$AT_REAL/oth\"}")" || fail "/ 후보: $R"
same "$R" "{\"suggestions\": [{\"path\": \"$AT_REAL/other/\"}], \"source\": \"folder\", \"cwd\": \"$AT_REAL/proj\"}" || fail "/로 물으면 보일 글이 넣을 글과 같아 label이 없다: $R"
pass "session.file_suggestions: ../·/는 그 폴더를 한 단계씩, 넣을 글은 절대 경로"

# 프로세스가 있으면: 후보는 여전히 코어가 세션 폴더에서 만들고 (CLI의 후보는 쓰지 않는다), CLI에는 셸 폴더만 빈 글로 묻는다.
# 셸이 세션 폴더면 상대 경로
SA="$("$BIN" new --cwd "$FILES")"
"$BIN" prompt "$SA" "후보 시험" --wait > /dev/null
FILES_REAL="$(python3 -I -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$FILES")"
R="$(rpcu session.file_suggestions "{\"sessionId\":\"$SA\",\"query\":\"mod1\"}")" || fail "file_suggestions: $R"
same "$R" "{\"suggestions\": [{\"path\": \"src/core/mod1.rs\"}], \"source\": \"folder\", \"cwd\": \"$FILES_REAL\"}" || fail "셸이 세션 폴더면 상대 경로: $R"
[ "$(raw_controls "$SA" file_suggestions | head -1)" = 'user e2e {"query": ""}' ] || fail "셸 폴더는 빈 글로 묻는다 (원본 in 줄 by user): $(raw_controls "$SA" file_suggestions)"
# 기록이 그대로면 다시 묻지 않는다 (띄운 뒤 1·3·8초의 mcp_status가 기록을 늘릴 수 있다: 그사이 기록이 늘었으면 이 검사는 건너뛴다).
# 한 번 더 물어 지금 기록으로 담아 둔 뒤 잰다
rpcu session.file_suggestions "{\"sessionId\":\"$SA\",\"query\":\"src\"}" > /dev/null || fail "file_suggestions 다시"
E0="$("$BIN" events "$SA" | wc -l)"
N="$(controls "$SA" | tr ' ' '\n' | grep -c '^file_suggestions$' || true)"
rpcu session.file_suggestions "{\"sessionId\":\"$SA\",\"query\":\"READ\"}" > /dev/null || fail "file_suggestions 또"
N2="$(controls "$SA" | tr ' ' '\n' | grep -c '^file_suggestions$' || true)"
if [ "$("$BIN" events "$SA" | wc -l)" = "$E0" ]; then
  [ "$N2" = "$N" ] || fail "기록이 그대로면 셸 폴더를 다시 묻지 않는다: $N → $N2"
else
  echo "  (그사이 기록이 늘어 다시 묻지 않기 검사는 건너뛴다)"
fi
pass "session.file_suggestions: 프로세스가 있어도 코어의 후보, 셸 폴더만 빈 글로 묻고 기록이 그대로면 다시 묻지 않는다"

# 셸이 다른 폴더로 갔으면(가짜 claude가 그 폴더를 알린다) 세션 폴더 안 후보도 절대 경로로 넣는다 (claude는 상대 @경로를 셸 폴더로 푼다)
"$BIN" stop > /dev/null
export PORCHR_FAKE_SHELL_CWD="$FILES_REAL/src"
SC="$("$BIN" new --cwd "$FILES")"
"$BIN" prompt "$SC" "cd 한 셸" --wait > /dev/null
R="$(rpcu session.file_suggestions "{\"sessionId\":\"$SC\",\"query\":\"mod1\"}")" || fail "file_suggestions: $R"
same "$R" "{\"suggestions\": [{\"path\": \"$FILES_REAL/src/core/mod1.rs\", \"label\": \"src/core/mod1.rs\"}], \"source\": \"folder\", \"cwd\": \"$FILES_REAL/src\"}" \
  || fail "셸이 다른 폴더면 절대 경로, 보일 글은 세션 폴더 기준: $R"
"$BIN" stop > /dev/null
export PORCHR_FAKE_SHELL_CWD=none
"$BIN" prompt "$SC" "셸 폴더를 싣지 않는 CLI" --wait > /dev/null
R="$(rpcu session.file_suggestions "{\"sessionId\":\"$SC\",\"query\":\"mod1\"}")" || fail "file_suggestions: $R"
same "$R" "{\"suggestions\": [{\"path\": \"$FILES_REAL/src/core/mod1.rs\", \"label\": \"src/core/mod1.rs\"}], \"source\": \"folder\"}" || fail "셸 폴더를 모르면 절대 경로, cwd 없음: $R"
"$BIN" stop > /dev/null
unset PORCHR_FAKE_SHELL_CWD
"$BIN" ls > /dev/null
pass "session.file_suggestions: 셸이 다른 폴더이거나 모르면 절대 경로로 넣는다"

# 권한 모드: 프로세스가 없으면 띄운 뒤 바꾼다. 첫 질문 전에도 initialize 답의 지금 모드가 머리줄에, 차례는 default → acceptEdits → plan →
# auto → default (bypass는 차례에 없다: 정한 모드가 bypass인 세션만. 이름을 골라 바꾸면 된다: 늘 --allow-dangerously-skip-permissions로 띄운다)
L0="$(launches)"
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SF\"}")" || fail "permission_mode.set: $R"
[ "$R" = '{"mode": "acceptEdits"}' ] || fail "다음 모드: $R"
[ "$(launches)" = "$((L0 + 1))" ] || fail "프로세스가 없으면 띄운다"
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--session-id"' || fail "새 세션은 --session-id로"
"$BIN" events "$SF" > "$TMP/pm.jsonl"
python3 -I - "$TMP/pm.jsonl" <<'PY' || fail "initialize의 지금 모드 → 바뀐 모드: $(grep permissionMode "$TMP/pm.jsonl")"
import json, sys
evs = [json.loads(l) for l in open(sys.argv[1])]
modes = [e["payload"]["permissionMode"] for e in evs if e["kind"] == "session_state" and "permissionMode" in e["payload"]]
assert modes == ["default", "acceptEdits"], modes
assert not [e for e in evs if e["kind"] == "turn_ended"]
launch = [e["payload"] for e in evs if e["kind"] == "agent_launch"][0]
assert {"file_suggestions", "set_permission_mode", "generate_session_title", "rename_session"} <= set(launch["controlRequests"]), launch["controlRequests"]
PY
[ "$(raw_controls "$SF" set_permission_mode)" = 'user e2e {"mode": "acceptEdits"}' ] || fail "원본 in 줄: 사용자가 누른 것 (by user, client): $(raw_controls "$SF" set_permission_mode)"
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SF\"}")"; [ "$R" = '{"mode": "plan"}' ] || fail "plan 다음: $R"
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SF\"}")"; [ "$R" = '{"mode": "auto"}' ] || fail "plan 다음 bypass는 건너뛰고(보내지 않고) auto: $R"
raw_controls "$SF" set_permission_mode | grep -q bypassPermissions && fail "다음 모드는 bypass를 보내지 않는다: $(raw_controls "$SF" set_permission_mode)"
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SF\"}")"; [ "$R" = '{"mode": "default"}' ] || fail "auto 다음은 default: $R"
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SF\",\"mode\":\"bypassPermissions\"}")"; [ "$R" = '{"mode": "bypassPermissions"}' ] || fail "이름을 골라 바꾸면 bypass도 된다 (manual로 정한 세션도): $R"
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SF\"}")"; [ "$R" = '{"mode": "auto"}' ] || fail "bypass의 다음은 auto: $R"
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SF\",\"mode\":\"nosuch\"}")" && fail "정한 모드를 CLI가 거절하면 오류: $R"
python3 -I -c 'import json,sys; r=json.loads(sys.argv[1]); assert r["code"]==1024 and "Invalid permission mode: nosuch" in r["message"], r' "$R" || fail "AGENT_REFUSED와 CLI의 글: $R"
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SF\",\"mode\":\"manual\"}")"; [ "$R" = '{"mode": "default"}' ] || fail "manual은 CLI가 default로: $R"
# 빨리 두 번 눌러도 한 칸씩 (세션마다 하나씩)
rpcu session.permission_mode.set "{\"sessionId\":\"$SF\"}" > "$TMP/pm1" & P1=$!
rpcu session.permission_mode.set "{\"sessionId\":\"$SF\"}" > "$TMP/pm2" & P2=$!
wait "$P1" "$P2" || fail "두 번 누르기"
[ "$(cat "$TMP/pm1" "$TMP/pm2" | sort | tr -d '\n')" = '{"mode": "acceptEdits"}{"mode": "plan"}' ] || fail "두 번 누르면 두 칸: $(cat "$TMP/pm1" "$TMP/pm2")"
[ "$(launches)" = "$((L0 + 1))" ] || fail "띄운 프로세스에 계속 보낸다"
pass "session.permission_mode.set: 띄운 뒤 바꾸기, 차례(bypass 없음)·이름으로 bypass·거절(AGENT_REFUSED)·manual, 빨리 눌러도 한 칸씩, 원본 by user"

# 띄우기만 하고 질문 없이 끝난 프로세스는 대화 기록이 없다: 다음에는 --resume하지 않는다
"$BIN" close "$SF" > /dev/null
"$BIN" prompt "$SF" "로그인이 5분 뒤 풀린다. 고쳐줘" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--session-id"' || fail "질문 없이 끝난 프로세스 뒤에도 --session-id: $(tail -1 "$TMP/argv-ub.log")"
pass "띄우기만 하고 질문 없이 끝난 프로세스 뒤는 --session-id (대화 기록이 없다)"

# 이어가기는 세션 안에서 바꾼 모드로 (Claude Code --resume처럼): CLI가 알린 default는 띄울 이름 manual로, 출처 agent
SM="$("$BIN" new --cwd "$FILES" --permission-mode auto)"
"$BIN" prompt "$SM" "모드 시험" --wait > /dev/null
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SM\",\"mode\":\"manual\"}")"; [ "$R" = '{"mode": "default"}' ] || fail "manual로: $R"
"$BIN" close "$SM" > /dev/null
"$BIN" prompt "$SM" "다시" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--resume"' && tail -1 "$TMP/argv-ub.log" | grep -q -- '"--permission-mode", "manual"' || fail "바꾼 모드로 이어간다: $(tail -1 "$TMP/argv-ub.log")"
"$BIN" events "$SM" > "$TMP/pm-resume.jsonl"
python3 -I - "$TMP/pm-resume.jsonl" "$TMP/state/sessions/$SM/session.json" <<'PY' || fail "agent_launch 출처 agent, 세션 메타 agentPermissionMode: $(cat "$TMP/state/sessions/$SM/session.json")"
import json, sys
launch = [json.loads(l)["payload"] for l in open(sys.argv[1]) if '"kind":"agent_launch"' in l]
g = [a for a in launch[-1]["args"] if a["group"] == "permission_mode"]
assert g == [{"group": "permission_mode", "args": ["--permission-mode", "manual"], "origin": "agent"}], g
m = json.load(open(sys.argv[2]))
assert (m["permissionMode"], m["agentPermissionMode"]) == ("auto", "default"), m
PY
pass "이어가기는 세션 안에서 바꾼 모드로 (출처 agent, CLI의 default는 manual로), 세션에 정한 모드는 그대로"

# sub는 부모가 지금 도는 모드를 이어받는다: SM은 auto로 정했고 지금 default(manual)
SMS="$("$BIN" new --cwd "$FILES" --parent "$SM")"
python3 -I -c 'import json,sys; m=json.load(open(sys.argv[1])); assert (m["permissionMode"], m["permissionOrigin"]) == ("manual", "agent"), m' "$TMP/state/sessions/$SMS/session.json" || fail "sub는 부모의 지금 모드 (출처 agent): $(cat "$TMP/state/sessions/$SMS/session.json")"
"$BIN" new --cwd "$FILES" --parent "$SM" --permission-mode auto > /dev/null 2>&1 && fail "부모의 지금 모드와 다른 모드로 sub를 만들 수 없다 (정한 모드 auto여도)"
"$BIN" prompt "$SMS" "sub 질문" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--permission-mode", "manual"' || fail "sub는 그 모드로 뜬다: $(tail -1 "$TMP/argv-ub.log")"
pass "sub는 부모가 세션 안에서 바꾼 지금 모드를 이어받는다 (출처 agent)"

# bypass로 정한 세션을 바꾼 모드로 이어가도 bypass는 켜지 않고 고를 수만 있게 (--allow-dangerously-skip-permissions는 늘 넘긴다).
# 정한 모드가 bypass인 세션은 다음 권한 모드 차례에 bypass를 남긴다
SBP="$("$BIN" new --cwd "$FILES" --permission-mode bypassPermissions)"
"$BIN" prompt "$SBP" "bypass 시험" --wait > /dev/null
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SBP\",\"mode\":\"manual\"}")"; [ "$R" = '{"mode": "default"}' ] || fail "manual로: $R"
"$BIN" close "$SBP" > /dev/null
"$BIN" prompt "$SBP" "다시" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--permission-mode", "manual"' && tail -1 "$TMP/argv-ub.log" | grep -q -- '"--allow-dangerously-skip-permissions"' || fail "바꾼 모드로 뜨고 bypass는 고를 수 있게: $(tail -1 "$TMP/argv-ub.log")"
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--dangerously-skip-permissions"' && fail "bypass를 켜지는 않는다: $(tail -1 "$TMP/argv-ub.log")"
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SBP\",\"mode\":\"bypassPermissions\"}")"; [ "$R" = '{"mode": "bypassPermissions"}' ] || fail "다시 bypass로 바꿀 수 있다: $R"
"$BIN" events "$SBP" > "$TMP/bp.jsonl"
python3 -I - "$TMP/bp.jsonl" <<'PY' || fail "agent_launch에 allow_bypass 갈래 (porchr가 늘 넘기는 것이라 출처 없음): $(grep agent_launch "$TMP/bp.jsonl" | tail -1)"
import json, sys
launch = [json.loads(l)["payload"] for l in open(sys.argv[1]) if '"kind":"agent_launch"' in l]
g = [a for a in launch[-1]["args"] if a["group"] in ("permission_mode", "allow_bypass")]
assert g == [{"group": "permission_mode", "args": ["--permission-mode", "manual"], "origin": "agent"},
             {"group": "allow_bypass", "args": ["--allow-dangerously-skip-permissions"]}], g
assert [a for a in launch[0]["args"] if a["group"] == "allow_bypass"] == [g[1]], "처음(bypass로 정한 모드로 띄움)에도 늘"
PY
rpcu session.permission_mode.set "{\"sessionId\":\"$SBP\",\"mode\":\"plan\"}" > /dev/null
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SBP\"}")"; [ "$R" = '{"mode": "bypassPermissions"}' ] || fail "bypass로 정한 세션은 plan 다음이 bypass: $R"
pass "bypass로 정한 세션을 바꾼 모드로 이어가도 --allow-dangerously-skip-permissions (켜지 않고 다시 고를 수 있게), 다음 권한 모드 차례에 bypass가 남는다"

# 정한 모드가 없는 세션 (세션 옵션·설정 파일·처음 실행 답이 모두 없다): 처음에는 --permission-mode를 넘기지 않는다. 세션 안에서 모드를
# 바꿨으면 이어 띄울 때 마지막 알린 모드를 넘긴다 (출처 agent): Claude Code -p는 기록에서 plan만 잇는다 (plan 턴 뒤에는 넘기지 않는다)
SU="$("$BIN" new --cwd "$FILES")"
"$BIN" prompt "$SU" "정한 모드 없음" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '--permission-mode' && fail "정한 모드가 없으면 넘기지 않는다: $(tail -1 "$TMP/argv-ub.log")"
"$BIN" close "$SU" > /dev/null
"$BIN" prompt "$SU" "바꾸지 않고 이어서" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--resume"' || fail "이어 띄운다: $(tail -1 "$TMP/argv-ub.log")"
tail -1 "$TMP/argv-ub.log" | grep -q -- '--permission-mode' && fail "바꾼 적이 없으면 이어 띄워도 넘기지 않는다: $(tail -1 "$TMP/argv-ub.log")"
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SU\",\"mode\":\"plan\"}")"; [ "$R" = '{"mode": "plan"}' ] || fail "plan으로: $R"
"$BIN" prompt "$SU" "plan 턴" --wait > /dev/null
"$BIN" close "$SU" > /dev/null
"$BIN" prompt "$SU" "이어서" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '--permission-mode' && fail "plan으로 턴이 돌았으면 기록이 plan을 잇는다 (넘기지 않는다): $(tail -1 "$TMP/argv-ub.log")"
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SU\",\"mode\":\"acceptEdits\"}")"; [ "$R" = '{"mode": "acceptEdits"}' ] || fail "acceptEdits로: $R"
"$BIN" close "$SU" > /dev/null
"$BIN" prompt "$SU" "턴 없이 바꾼 뒤" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--permission-mode", "acceptEdits"' || fail "턴 없이 바꾼 모드로 이어 띄운다: $(tail -1 "$TMP/argv-ub.log")"
"$BIN" close "$SU" > /dev/null
"$BIN" prompt "$SU" "acceptEdits 턴 뒤" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--permission-mode", "acceptEdits"' || fail "그 모드로 턴이 돌았어도 넘긴다 (기록은 plan만 잇는다): $(tail -1 "$TMP/argv-ub.log")"
"$BIN" events "$SU" > "$TMP/pm-undecided.jsonl"
python3 -I - "$TMP/pm-undecided.jsonl" "$TMP/state/sessions/$SU/session.json" <<'PY' || fail "정한 모드 없는 세션의 이어 띄우기: $(grep -c agent_launch "$TMP/pm-undecided.jsonl") $(cat "$TMP/state/sessions/$SU/session.json")"
import json, sys
evs = [json.loads(l) for l in open(sys.argv[1])]
launches = [i for i, e in enumerate(evs) if e["kind"] == "agent_launch"]
assert len(launches) == 5, launches
def first_mode(i):
    return next(e["payload"]["permissionMode"] for e in evs[i + 1:] if e["kind"] == "session_state" and e["payload"].get("permissionMode"))
groups = [[a for a in evs[i]["payload"]["args"] if a["group"] == "permission_mode"] for i in launches]
assert groups[:3] == [[], [], []], groups
assert groups[3:] == [[{"group": "permission_mode", "args": ["--permission-mode", "acceptEdits"], "origin": "agent"}]] * 2, groups
assert [first_mode(i) for i in launches] == ["default", "default", "plan", "acceptEdits", "acceptEdits"], [first_mode(i) for i in launches]
m = json.load(open(sys.argv[2]))
assert (m.get("permissionMode"), m.get("permissionOrigin"), m["agentPermissionMode"], m.get("agentPermissionChanged")) == (None, None, "acceptEdits", True), m
assert isinstance(m.get("agentRecordSeen"), int), m
PY
pass "정한 모드가 없는 세션: 바꾸지 않으면 넘기지 않고, 바꾼 모드는 그 모드로 턴이 돌았어도 넘긴다 (출처 agent, plan은 기록이 잇는다), 정한 모드는 그대로 없다"

# 닫은 사이 porchr 밖(터미널)에서 그 대화를 이어 모드를 바꿨으면 그 모드를 넘긴다 (이 대화에서 마지막으로 고른 모드, porchr가 알던 모드는
# 낡았다): 터미널에서 acceptEdits로 질문한 줄(entrypoint cli), 터미널에서 Shift+Tab만 눌러 남은 permission-mode 줄. 그 뒤 porchr의 claude가
# 턴마다 다시 붙이는 옛 permission-mode 줄은 밖에서 바꾼 것으로 보지 않는다 (porchr가 턴 끝에 본 길이 앞)
REC_SU="$(python3 -I -c 'import glob,os,sys; print(glob.glob(os.path.join(sys.argv[1], ".claude/projects/*", sys.argv[2] + ".jsonl"))[0])' "$HOME" "$SU")"
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SU\",\"mode\":\"manual\"}")"; [ "$R" = '{"mode": "default"}' ] || fail "manual로: $R"
"$BIN" close "$SU" > /dev/null
python3 -I -c '
import json, sys
with open(sys.argv[1], "a") as f:
    f.write(json.dumps({"type": "user", "message": {"role": "user", "content": "터미널에서 acceptEdits로"}, "permissionMode": "acceptEdits", "entrypoint": "cli", "sessionId": sys.argv[2], "isSidechain": False}) + "\n")
    f.write(json.dumps({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": "터미널 답"}]}, "entrypoint": "cli", "sessionId": sys.argv[2]}) + "\n")
' "$REC_SU" "$SU"
"$BIN" prompt "$SU" "터미널에서 이은 뒤" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--permission-mode", "acceptEdits"' || fail "터미널에서 바꿔 질문한 모드(acceptEdits)를 넘긴다 (porchr가 알던 manual이 아니다): $(tail -1 "$TMP/argv-ub.log")"
"$BIN" close "$SU" > /dev/null
python3 -I -c 'import json,sys; open(sys.argv[1],"a").write(json.dumps({"type":"permission-mode","permissionMode":"plan","sessionId":sys.argv[2]})+"\n")' "$REC_SU" "$SU"
"$BIN" prompt "$SU" "터미널에서 모드만 바꾼 뒤" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--permission-mode", "plan"' || fail "터미널에서 질문 없이 바꾼 모드(permission-mode 줄)를 넘긴다: $(tail -1 "$TMP/argv-ub.log")"
grep -c '"type": "permission-mode"' "$REC_SU" | grep -qx 2 || fail "가짜 claude가 턴 중에 옛 permission-mode 줄을 다시 붙인다: $(grep -c '"type": "permission-mode"' "$REC_SU")"
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SU\",\"mode\":\"acceptEdits\"}")"; [ "$R" = '{"mode": "acceptEdits"}' ] || fail "acceptEdits로: $R"
"$BIN" close "$SU" > /dev/null
"$BIN" prompt "$SU" "porchr에서 다시 바꾼 뒤" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--permission-mode", "acceptEdits"' || fail "다시 붙인 옛 permission-mode 줄(plan)이 아니라 porchr에서 바꾼 모드: $(tail -1 "$TMP/argv-ub.log")"
"$BIN" events "$SU" > "$TMP/pm-outside.jsonl"
python3 -I - "$TMP/pm-outside.jsonl" <<'PY' || fail "터미널에서 이은 뒤 뜬 모드: $(grep -c agent_launch "$TMP/pm-outside.jsonl")"
import json, sys
evs = [json.loads(l) for l in open(sys.argv[1])]
launches = [i for i, e in enumerate(evs) if e["kind"] == "agent_launch"]
assert len(launches) == 8, launches
firsts = [next(e["payload"]["permissionMode"] for e in evs[i + 1:] if e["kind"] == "session_state" and e["payload"].get("permissionMode")) for i in launches[5:]]
assert firsts == ["acceptEdits", "plan", "acceptEdits"], firsts
PY
pass "정한 모드가 없는 세션을 닫은 사이 porchr 밖에서 바꾼 모드(터미널 질문 줄·permission-mode 줄)로 이어 띄우고, 다시 붙인 옛 줄은 보지 않는다"

# 정한 모드가 있는 세션도 닫은 사이 porchr 밖에서 바꾼 모드로 이어 띄운다 (그 대화에서 마지막으로 고른 모드가 정한 모드를 이긴다, 출처 agent):
# 터미널 질문 줄(acceptEdits). 밖에서 고른 bypass는 잇지 않는다 (porchr가 알던 모드 acceptEdits). 터미널 permission-mode 줄(plan). porchr에서
# 정한 모드로 되돌리면 정한 모드(출처 session): 그 사이 porchr의 claude가 턴마다 다시 붙인 옛 permission-mode 줄(plan)은 보지 않는다
SD="$("$BIN" new --cwd "$FILES" --permission-mode manual)"
"$BIN" prompt "$SD" "정한 모드 manual" --wait > /dev/null
"$BIN" close "$SD" > /dev/null
REC_SD="$(python3 -I -c 'import glob,os,sys; print(glob.glob(os.path.join(sys.argv[1], ".claude/projects/*", sys.argv[2] + ".jsonl"))[0])' "$HOME" "$SD")"
python3 -I -c '
import json, sys
with open(sys.argv[1], "a") as f:
    f.write(json.dumps({"type": "user", "message": {"role": "user", "content": "터미널에서 acceptEdits로"}, "permissionMode": "acceptEdits", "entrypoint": "cli", "sessionId": sys.argv[2], "isSidechain": False}) + "\n")
    f.write(json.dumps({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": "터미널 답"}]}, "entrypoint": "cli", "sessionId": sys.argv[2]}) + "\n")
' "$REC_SD" "$SD"
"$BIN" prompt "$SD" "터미널에서 이은 뒤" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--permission-mode", "acceptEdits"' || fail "정한 모드가 있어도 터미널에서 바꿔 질문한 모드(acceptEdits)를 넘긴다 (정한 manual이 아니다): $(tail -1 "$TMP/argv-ub.log")"
"$BIN" close "$SD" > /dev/null
python3 -I -c 'import json,sys; open(sys.argv[1],"a").write(json.dumps({"type":"permission-mode","permissionMode":"bypassPermissions","sessionId":sys.argv[2]})+"\n")' "$REC_SD" "$SD"
"$BIN" prompt "$SD" "터미널에서 bypass로 바꾼 뒤" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--permission-mode", "acceptEdits"' || fail "밖에서 고른 bypass는 잇지 않는다: porchr가 알던 모드(acceptEdits): $(tail -1 "$TMP/argv-ub.log")"
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--permission-mode", "bypassPermissions"\|"--dangerously-skip-permissions"' && fail "manual로 정한 세션은 bypass로 띄우지 않는다 (고를 수만 있게: --allow-dangerously-skip-permissions는 늘): $(tail -1 "$TMP/argv-ub.log")"
"$BIN" close "$SD" > /dev/null
python3 -I -c 'import json,sys; open(sys.argv[1],"a").write(json.dumps({"type":"permission-mode","permissionMode":"plan","sessionId":sys.argv[2]})+"\n")' "$REC_SD" "$SD"
"$BIN" prompt "$SD" "터미널에서 모드만 바꾼 뒤" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--permission-mode", "plan"' || fail "정한 모드가 있어도 터미널에서 질문 없이 바꾼 모드(permission-mode 줄)를 넘긴다: $(tail -1 "$TMP/argv-ub.log")"
[ "$(grep -c '"type": "permission-mode", "permissionMode": "plan"' "$REC_SD")" = 2 ] || fail "가짜 claude가 porchr 턴 중에 옛 permission-mode 줄(plan)을 다시 붙인다: $(grep -c '"type": "permission-mode"' "$REC_SD")"
R="$(rpcu session.permission_mode.set "{\"sessionId\":\"$SD\",\"mode\":\"manual\"}")"; [ "$R" = '{"mode": "default"}' ] || fail "manual로: $R"
"$BIN" close "$SD" > /dev/null
"$BIN" prompt "$SD" "porchr에서 정한 모드로 되돌린 뒤" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--permission-mode", "manual"' || fail "다시 붙인 옛 permission-mode 줄(plan)이 아니라 정한 모드: $(tail -1 "$TMP/argv-ub.log")"
"$BIN" events "$SD" > "$TMP/pm-decided-outside.jsonl"
python3 -I - "$TMP/pm-decided-outside.jsonl" "$TMP/state/sessions/$SD/session.json" <<'PY' || fail "정한 모드가 있는 세션을 터미널에서 이은 뒤 뜬 모드: $(grep -c agent_launch "$TMP/pm-decided-outside.jsonl") $(cat "$TMP/state/sessions/$SD/session.json")"
import json, sys
evs = [json.loads(l) for l in open(sys.argv[1])]
launches = [i for i, e in enumerate(evs) if e["kind"] == "agent_launch"]
assert len(launches) == 5, launches
groups = [[(a["args"], a["origin"]) for a in evs[i]["payload"]["args"] if a["group"] == "permission_mode"] for i in launches]
assert all([a["args"] for a in evs[i]["payload"]["args"] if a["group"] == "allow_bypass"] == [["--allow-dangerously-skip-permissions"]] for i in launches), "늘 고를 수만 있게"
assert groups == [[(["--permission-mode", "manual"], "session")],
                  [(["--permission-mode", "acceptEdits"], "agent")],
                  [(["--permission-mode", "acceptEdits"], "agent")],
                  [(["--permission-mode", "plan"], "agent")],
                  [(["--permission-mode", "manual"], "session")]], groups
firsts = [next(e["payload"]["permissionMode"] for e in evs[i + 1:] if e["kind"] == "session_state" and e["payload"].get("permissionMode")) for i in launches]
assert firsts == ["default", "acceptEdits", "acceptEdits", "plan", "default"], firsts
m = json.load(open(sys.argv[2]))
assert (m["permissionMode"], m["permissionOrigin"]) == ("manual", "session"), m
PY
pass "정한 모드가 있는 세션도 닫은 사이 porchr 밖에서 바꾼 모드(터미널 질문 줄·permission-mode 줄)로 이어 띄우고 (출처 agent, 정한 모드는 그대로), 밖의 bypass와 다시 붙인 옛 줄은 보지 않는다"

# 세션 이름 = CLI 제목: 첫 질문을 보내면 한 번, porchr가 스스로 (by porchr), 글 그대로·persist. 첫 질문은 이름이 되지 않는다
wait_for '[ "$(title_of "$SF")" = "제목: 로그인이 5분 뒤 풀린다. 고쳐줘 agent" ]' || fail "자동 이름이 CLI 제목으로: $(title_of "$SF")"
[ "$(raw_controls "$SF" generate_session_title)" = 'porchr None {"description": "로그인이 5분 뒤 풀린다. 고쳐줘", "persist": true}' ] || fail "원본: $(raw_controls "$SF" generate_session_title)"
"$BIN" events "$SF" --text > "$TMP/sf.txt"  # 파일로: 제목은 턴 도중에 와서 그 줄이 앞쪽이다 (grep -q + pipefail이면 SIGPIPE)
grep -q "\[세션 이름 바꿈\] 제목: 로그인이 5분 뒤 풀린다. 고쳐줘 (에이전트 제목, 앞 이름 -)" "$TMP/sf.txt" || fail "보이는 이름이 바뀌면 session_renamed (앞 이름 없음): $(grep '이름 바꿈' "$TMP/sf.txt")"
"$BIN" prompt "$SF" "둘째 질문" --wait > /dev/null
sleep 0.3
[ "$(controls "$SF" | tr ' ' '\n' | grep -c '^generate_session_title$')" = 1 ] || fail "제목은 한 번만 묻는다: $(controls "$SF")"
pass "세션 이름 = CLI 제목 (첫 질문을 보낼 때 한 번, by porchr, persist)"

# 슬래시 명령뿐인 첫 질문은 건너뛰고 다음 질문에. [claude] session_title = false로 끈다: 이름 없음 (첫 질문은 이름이 되지 않는다)
SS="$("$BIN" new --cwd "$FILES")"
"$BIN" prompt "$SS" "/effort low" --wait > /dev/null
sleep 0.3
[ -z "$(controls "$SS")" ] || fail "슬래시 명령뿐인 질문 뒤에는 묻지 않는다: $(controls "$SS")"
"$BIN" prompt "$SS" "README 정리" --wait > /dev/null
wait_for '[ "$(title_of "$SS")" = "제목: README 정리 agent" ]' || fail "다음 질문에 묻는다: $(title_of "$SS") / $(controls "$SS")"
printf "$KO"'[claude]\nsession_title = false\n' > "$PORCHR_CONFIG"
SO="$("$BIN" new --cwd "$FILES")"
"$BIN" prompt "$SO" "끈 세션" --wait > /dev/null
sleep 0.3
[ -z "$(controls "$SO")" ] && [ "$(title_of "$SO")" = " " ] || fail "꺼져 있으면 묻지 않고 이름도 없다: $(controls "$SO") / $(title_of "$SO")"
printf "$KO" > "$PORCHR_CONFIG"
pass "제목: 슬래시 명령뿐인 질문은 건너뛰고, [claude] session_title = false로 끈다 (이름 없음)"

# 이름 알리기: 사용자가 이름을 바꾸면 CLI에도 (by user). CLI가 알리는 session_title_changed는 상태 신호(흐린 줄 아님)이고 되돌려 보내지 않는다
"$BIN" rename "$SF" 내 이름 > /dev/null
wait_for '[ -n "$(raw_controls "$SF" rename_session)" ]' || fail "프로세스가 있으면 rename_session"
[ "$(raw_controls "$SF" rename_session)" = 'user porchr-cli {"title": "내 이름"}' ] || fail "원본: $(raw_controls "$SF" rename_session)"
# CLI 쪽에서 바꾼 이름 (`/rename`): 사용자 이름으로 받는다
"$BIN" prompt "$SF" "/rename CLI 쪽 이름" --wait > /dev/null
wait_for '[ "$(title_of "$SF")" = "CLI 쪽 이름 user" ]' || fail "CLI 쪽에서 바꾼 이름은 사용자 이름: $(title_of "$SF")"
[ "$(raw_controls "$SF" rename_session | wc -l | tr -d ' ')" = 1 ] || fail "CLI가 알린 이름을 되돌려 보내지 않는다: $(raw_controls "$SF" rename_session)"
# 프로세스가 없을 때 바꾼 이름은 다음에 띄운 뒤 알린다 (by porchr). --resume의 session_title_changed(전 이름)는 사용자 이름이 되지 않는다
"$BIN" close "$SF" > /dev/null
"$BIN" rename "$SF" 닫힌 뒤 이름 > /dev/null
[ "$(raw_controls "$SF" rename_session | wc -l | tr -d ' ')" = 1 ] || fail "프로세스가 없으면 보내지 않는다"
"$BIN" prompt "$SF" "다시" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--resume"' || fail "질문한 세션은 --resume"
# 이어가기: CLI가 이어 온 이름(전 이름)을 알린 뒤 정한다. porchr에서 바꾼 이름이 이긴다
wait_for '[ "$(raw_controls "$SF" rename_session | tail -1)" = '"'"'porchr None {"title": "닫힌 뒤 이름"}'"'"' ]' || fail "띄운 뒤 알린다: $(raw_controls "$SF" rename_session)"
sleep 0.3
[ "$(title_of "$SF")" = "닫힌 뒤 이름 user" ] || fail "--resume이 알린 전 이름은 받지 않는다: $(title_of "$SF")"
# 다른 곳에서 바꾼 뒤 --resume: 그 이름을 사용자 이름으로 받고 되돌려 보내지 않는다
"$BIN" close "$SF" > /dev/null
printf '밖에서 바꾼 이름' > "$TMP/names/$SF.name"
"$BIN" prompt "$SF" "또" --wait > /dev/null
wait_for '[ "$(title_of "$SF")" = "밖에서 바꾼 이름 user" ]' || fail "다른 곳에서 바꾼 이름: $(title_of "$SF")"
sleep 0.3
[ "$(raw_controls "$SF" rename_session | wc -l | tr -d ' ')" = 2 ] || fail "받은 이름은 되돌려 보내지 않는다: $(raw_controls "$SF" rename_session)"
# 사용자 이름을 지우면 그때 보이는 자동 이름(CLI 제목)으로 알린다
"$BIN" rename "$SF" > /dev/null
wait_for '[ "$(raw_controls "$SF" rename_session | wc -l | tr -d " ")" = 3 ]' || fail "지우면 자동 이름으로 알린다"
[ "$(raw_controls "$SF" rename_session | tail -1)" = 'user porchr-cli {"title": "제목: 로그인이 5분 뒤 풀린다. 고쳐줘"}' ] || fail "자동 이름: $(raw_controls "$SF" rename_session)"
# 첫 질문 전에 알린 이름은 Claude Code가 그 턴이 돌 때 기록한다: 질문 없이 끝나면 남지 않아 다음에 띄울 때 다시 알린다 (2.1.323으로 확인)
SR="$("$BIN" new --cwd "$FILES")"
"$BIN" rename "$SR" 첫 턴 전 이름 > /dev/null
rpcu session.permission_mode.set "{\"sessionId\":\"$SR\"}" > /dev/null || fail "모드 바꾸기로 띄우기"
wait_for '[ "$(raw_controls "$SR" rename_session)" = '"'"'porchr None {"title": "첫 턴 전 이름"}'"'"' ]' || fail "띄운 뒤 알린다: $(raw_controls "$SR" rename_session)"
"$BIN" close "$SR" > /dev/null
"$BIN" prompt "$SR" "첫 질문" --wait > /dev/null
tail -1 "$TMP/argv-ub.log" | grep -q -- '"--session-id"' || fail "질문 없이 끝난 세션은 새로 연다"
wait_for '[ "$(raw_controls "$SR" rename_session | wc -l | tr -d " ")" = 2 ]' || fail "질문 없이 끝난 프로세스에 알린 이름은 다시 알린다: $(raw_controls "$SR" rename_session)"
[ "$(raw_controls "$SR" rename_session | tail -1)" = 'porchr None {"title": "첫 턴 전 이름"}' ] || fail "다시 알린 이름: $(raw_controls "$SR" rename_session)"
N="$(cat "$TMP"/state/sessions/*/events.jsonl | grep -c 'session_title_changed' || true)"; [ "$N" = 0 ] || fail "session_title_changed는 이벤트가 되지 않는다 (원본에만): $N"
grep -q '"subtype": *"session_title_changed"' "$TMP/state/sessions/$SF/raw.jsonl" || fail "원본에는 남는다"
"$BIN" stop > /dev/null
unset PORCHR_FAKE_CONTROL_LOG PORCHR_FAKE_NAME_DIR PORCHR_FAKE_TITLES
pass "이름 알리기: 바꾸면 CLI에도(by user), 없으면 띄운 뒤(by porchr, 이어가기면 이어 온 이름을 본 뒤), CLI 쪽 이름은 사용자 이름으로 받고 되돌리지 않는다, 질문 없이 끝난 프로세스에 알린 이름은 다시, session_title_changed는 상태 신호"

# 구독 사용량 모으기: 코어가 모든 세션의 rate_limit 이벤트에서 에이전트마다 가장 최근 값을 모은다 (usage.get).
# 값이 다를 때만 모든 연결에 usage.changed, 같은 값이면 받은 때·세션만 고친다. 코어를 다시 띄워도 남는다 (<state>/usage.json).
# 가짜 claude는 턴마다 진짜 모양의 rate_limit_event를 낸다 (값은 PORCHR_FAKE_USAGE_FILE, 턴마다 읽는다). 머리줄의 모델 표시 이름(modelName)도
"$BIN" stop > /dev/null
USAGE_FILE="$TMP/usage-info.json"
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl" PORCHR_FAKE_USAGE_FILE="$USAGE_FILE"
usage_info() {  # 5시간 쓴 비율, 7일 쓴 비율, "opus"면 창 seven_day_opus를 더해 이름순이 아닌 차례로 (seven_day_opus, seven_day, five_hour)
  python3 -I - "$1" "$2" "${3:-}" > "$USAGE_FILE" <<'PY'
import json, sys
five = {"utilization": float(sys.argv[1]), "resetsAt": 1794733800, "status": "allowed"}
seven = {"utilization": float(sys.argv[2]), "resetsAt": 1795021200, "status": "allowed_warning"}
opus = {"utilization": 0.5, "resetsAt": 1795021200, "status": "allowed"}
windows = {"seven_day_opus": opus, "seven_day": seven, "five_hour": five} if sys.argv[3] == "opus" else {"five_hour": five, "seven_day": seven}
print(json.dumps({"status": "allowed", "resetsAt": 1794733800, "rateLimitType": "five_hour", "overageStatus": "rejected",
                  "overageDisabledReason": "org_level_disabled_until", "isUsingOverage": False, "unifiedWindows": windows}))
PY
}
usage_info 0.31 0.42
UA="$("$BIN" new --cwd "$SANDBOX")"
mkdir -p "$TMP/usage-b"
UB="$("$BIN" new --cwd "$TMP/usage-b")"
# 다른 연결: 아무것도 구독하지 않아도 usage.changed를 받는다 (받은 것마다 한 줄)
python3 -I - "$PORCHR_SOCKET" > "$TMP/usage-notes.jsonl" <<'PY' &
import json, socket, sys
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1])
buf = b""
while True:
    chunk = s.recv(65536)
    if not chunk:
        break
    buf += chunk
    while b"\n" in buf:
        line, buf = buf.split(b"\n", 1)
        m = json.loads(line)
        if m.get("method") == "usage.changed":
            print(json.dumps(m["params"], ensure_ascii=False), flush=True)
PY
ULISTEN=$!
sleep 0.3
usage_notes() { grep -c . "$TMP/usage-notes.jsonl" || true; }
# 세션 id, 그 세션의 마지막 rate_limit 이벤트 ts
last_rate_ts() { "$BIN" events "$1" | python3 -I -c 'import json,sys; print([e["ts"] for e in map(json.loads, sys.stdin) if e["kind"]=="rate_limit"][-1])'; }
check_usage() {  # usage.get 결과, 세션, 그 세션의 마지막 rate_limit ts, 5시간, 7일, 창 차례
  python3 -I - "$@" <<'PY'
import json, sys
r, sid, ts, five, seven, order = json.loads(sys.argv[1]), sys.argv[2], int(sys.argv[3]), float(sys.argv[4]), float(sys.argv[5]), sys.argv[6].split(",")
assert [a["agent"] for a in r["agents"]] == ["claude"], r
u = r["agents"][0]
assert u["sessionId"] == sid and u["ts"] == ts, (u, sid, ts)
rl = u["rateLimit"]
assert (rl["status"], rl["fiveHour"], rl["sevenDay"], rl["resetsAt"]) == ("allowed", five, seven, 1794733800), rl
assert (rl["limitType"], rl["overageStatus"], rl["overageDisabledReason"], rl["usingOverage"]) == ("five_hour", "rejected", "org_level_disabled_until", False), rl
w = {x["name"]: x for x in rl["windows"]}
assert [x["name"] for x in rl["windows"]] == order, rl["windows"]
assert w["five_hour"] == {"name": "five_hour", "utilization": five, "resetsAt": 1794733800, "status": "allowed"}, w
assert w["seven_day"] == {"name": "seven_day", "utilization": seven, "resetsAt": 1795021200, "status": "allowed_warning"}, w
PY
}
"$BIN" prompt "$UA" "사용량 하나" --wait > /dev/null
wait_for '[ "$(usage_notes)" = 1 ]' || fail "앞 값과 다르면 usage.changed: $(cat "$TMP/usage-notes.jsonl")"
# 다른 세션이 같은 값: 알림은 없고 받은 때·세션만 바뀐다
"$BIN" prompt "$UB" "사용량 둘" --wait > /dev/null
sleep 0.3
[ "$(usage_notes)" = 1 ] || fail "같은 값이면 usage.changed가 없다: $(cat "$TMP/usage-notes.jsonl")"
U="$(rpc usage.get '{}')" || fail "usage.get: $U"
check_usage "$U" "$UB" "$(last_rate_ts "$UB")" 0.31 0.42 five_hour,seven_day || fail "usage.get은 마지막으로 받은 세션·때 (위 오류): $U"
python3 -I - "$(head -1 "$TMP/usage-notes.jsonl")" "$UA" "$(last_rate_ts "$UA")" <<'PY' || fail "usage.changed의 모양: $(head -1 "$TMP/usage-notes.jsonl")"
import json, sys
n = json.loads(sys.argv[1])
assert (n["agent"], n["sessionId"], n["ts"], n["rateLimit"]["fiveHour"]) == ("claude", sys.argv[2], int(sys.argv[3]), 0.31), n
PY
# 값이 바뀌면 다시 알린다. 창 차례는 five_hour·seven_day·나머지 이름순 (CLI가 어떤 차례로 주든)
usage_info 0.35 0.42 opus
"$BIN" prompt "$UA" "사용량 셋" --wait > /dev/null
wait_for '[ "$(usage_notes)" = 2 ]' || fail "값이 바뀌면 다시 usage.changed: $(cat "$TMP/usage-notes.jsonl")"
U="$(rpc usage.get '{}')"
check_usage "$U" "$UA" "$(last_rate_ts "$UA")" 0.35 0.42 five_hour,seven_day,seven_day_opus || fail "바뀐 값, 창은 정해진 차례 (위 오류): $U"
# 다른 세션(UB)이 새 값을 알린 뒤 UA에서 /clear: 가른 새 세션 머리줄에는 UA의 옛 값(0.35)을 다시 내지만, 받은 값이 아니라 모으지 않는다
# (usage.get·usage.json이 옛 값으로 되돌아가지 않고 알림도 없다)
usage_info 0.40 0.42 opus
"$BIN" prompt "$UB" "사용량 넷" --wait > /dev/null
wait_for '[ "$(usage_notes)" = 3 ]' || fail "UB의 새 값: $(cat "$TMP/usage-notes.jsonl")"
UB_TS="$(last_rate_ts "$UB")"
"$BIN" prompt "$UA" "/clear" --wait > /dev/null
UAC="$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["clearedTo"][0])' "$TMP/state/sessions/$UA/session.json")" || fail "/clear: 새 세션이 없다"
"$BIN" events "$UAC" > "$TMP/usage-clear.jsonl"
python3 -I -c 'import json,sys; r=[e["payload"] for e in map(json.loads, open(sys.argv[1])) if e["kind"]=="rate_limit"]; sys.exit(0 if r and r[0]["fiveHour"]==0.35 else 1)' "$TMP/usage-clear.jsonl" || fail "가른 새 세션 머리줄에 앞 세션의 사용률을 다시 낸다: $(cat "$TMP/usage-clear.jsonl")"
sleep 0.3
[ "$(usage_notes)" = 3 ] || fail "/clear의 다시 내기는 받은 값이 아니라 usage.changed가 없다: $(cat "$TMP/usage-notes.jsonl")"
U="$(rpc usage.get '{}')"
check_usage "$U" "$UB" "$UB_TS" 0.40 0.42 five_hour,seven_day,seven_day_opus || fail "/clear 뒤에도 usage.get은 UB의 새 값·때 (위 오류): $U"
# 머리줄의 모델 표시 이름: initialize 답 models[]에서 init 모델(claude-opus-5-5)의 displayName (default 줄보다 opus 줄)
"$BIN" events "$UB" | python3 -I -c '
import json, sys
p = [e["payload"] for e in map(json.loads, sys.stdin) if e["kind"] == "session_state" and "model" in e["payload"]]
assert p and p[0]["model"] == "claude-opus-5-5" and p[0].get("modelName") == "Opus 5.5", p
' || fail "session_state에 modelName (위 오류)"
# 코어를 다시 띄워도 남는다: 내용이 마지막으로 바뀐 값·때·세션
kill "$ULISTEN" 2>/dev/null || true
"$BIN" stop > /dev/null
[ -f "$TMP/state/usage.json" ] || fail "<state>/usage.json"
UJ="$("$BIN" usage --json)" || fail "porchr usage --json: $UJ"
check_usage "$UJ" "$UB" "$UB_TS" 0.40 0.42 five_hour,seven_day,seven_day_opus || fail "다시 뜬 코어의 porchr usage --json = UsageResult 그대로 (위 오류): $UJ"
UT="$("$BIN" usage)"
for want in "claude" "${UB:0:8}" "five_hour" "40%" "seven_day " "42%" "seven_day_opus" "50%" "allowed_warning" "rejected" "org_level_disabled_until"; do
  grep -q -- "$want" <<<"$UT" || fail "porchr usage 글에 $want: $UT"
done
"$BIN" stop > /dev/null
# 받은 적 없으면 그렇다고 (빈 목록)
rm -f "$TMP/state/usage.json"
[ "$("$BIN" usage --json)" = '{"agents":[]}' ] || fail "받은 적 없으면 빈 목록: $("$BIN" usage --json)"
grep -q "받은 사용량이 없다" <<<"$("$BIN" usage)" || fail "받은 적 없으면 그렇다고: $("$BIN" usage)"
"$BIN" stop > /dev/null
# 머리줄의 모델 = 지금 답하는 모델 (plan 모드처럼 init은 opus 그대로인데 sonnet이 답한다): 답이 오면 sonnet, 다음 턴의 init이 opus 그대로여도
# sonnet. 문맥 사용량은 본 에이전트의 답마다 input + cache_creation + cache_read(출력은 빼고), 창은 그 답을 한 모델의 것
export PORCHR_FAKE_ANSWER_MODEL=claude-sonnet-5-5
UM="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$UM" "하나" --wait > /dev/null
"$BIN" prompt "$UM" "둘" --wait > /dev/null
"$BIN" events "$UM" > "$TMP/usage-model.jsonl"
python3 -I - "$TMP/usage-model.jsonl" <<'PY' || fail "답하는 모델·문맥 사용량 (위 오류)"
import json, sys
ev = [json.loads(l) for l in open(sys.argv[1])]
models = [(e["payload"]["model"], e["payload"].get("modelName")) for e in ev if e["kind"] == "session_state" and "model" in e["payload"]]
# 띄우자마자 get_settings 답(applied.model)·init은 opus, 답이 오면 sonnet. 둘째 턴의 init(opus 그대로)은 되돌리지 않는다
assert [m for m, _ in models] == ["claude-opus-5-5", "claude-sonnet-5-5"], models
assert models[-1] == ("claude-sonnet-5-5", "Sonnet 5.5"), models
# 녹화 multiturn: 첫 턴은 창을 result에서 배워 턴 끝에 (2 + 10620 + 13416), 둘째 턴은 답에서·턴 끝에 (2 + 11143 + 15207)
ctx = [(e["payload"]["used"], e["payload"]["size"]) for e in ev if e["kind"] == "usage_update"]
assert ctx == [(24038, 1000000), (26352, 1000000), (26352, 1000000)], ctx
i_answer = next(i for i, e in enumerate(ev) if e["kind"] == "session_state" and e["payload"].get("model") == "claude-sonnet-5-5")
i_ctx = [i for i, e in enumerate(ev) if e["kind"] == "usage_update"][1]
ends = [i for i, e in enumerate(ev) if e["kind"] == "turn_ended"]
assert ends[0] < i_ctx < ends[1], ("둘째 턴의 답에서 턴이 끝나기 전에", ends, i_ctx)
assert i_answer < ends[0], "첫 턴의 답에서 모델이 바뀐다"
PY
"$BIN" stop > /dev/null
unset PORCHR_FAKE_USAGE_FILE PORCHR_FAKE_ANSWER_MODEL
pass "구독 사용량: 모든 세션에서 에이전트마다 마지막 값(usage.get), 값이 다를 때만 usage.changed(/clear 다시 내기는 모으지 않는다), 창은 five_hour·seven_day·이름순, 코어를 다시 띄워도 남는다(porchr usage), modelName, 머리줄 모델 = 지금 답하는 모델, 문맥은 답마다 터미널 셈법"

# 머리줄 ctx를 첫 답부터 (porchr#13): claude를 띄우면 어댑터가 get_context_usage {detail: summary}로 문맥 창 크기를 먼저 안다.
# 그래서 새 프로세스의 첫 답에서 usage_update가 턴 끝 앞에 나온다 (다시 띄운 프로세스도). 턴 끝 modelUsage.contextWindow가 오면 그것이 이긴다:
# 가짜는 get_context_usage에 200000, 녹화의 result는 1000000이라 둘이 갈린다. 이 요청을 모르는 CLI면 오류 답을 조용히 넘기고 지금처럼 턴 끝에
"$BIN" stop > /dev/null
sstate() { rpc session.list '{}' | python3 -I -c 'import json,sys; print(next(i["state"] for i in json.load(sys.stdin) if i["sessionId"] == sys.argv[1]))' "$1"; }
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl" PORCHR_FAKE_CONTEXT_WINDOW=200000
CX="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$CX" "하나" --wait > /dev/null
"$BIN" close "$CX" > /dev/null
wait_for '[ "$(sstate "$CX")" = exited ]' || fail "close 뒤 프로세스가 끝난다: $(sstate "$CX")"
"$BIN" prompt "$CX" "둘" --wait > /dev/null
"$BIN" events "$CX" > "$TMP/ctx-early.jsonl"
python3 -I - "$TMP/ctx-early.jsonl" <<'PY' || fail "새 프로세스마다 첫 답부터 ctx (위 오류)"
import json, sys
ev = [json.loads(l) for l in open(sys.argv[1])]
launches = [i for i, e in enumerate(ev) if e["kind"] == "agent_launch"]
assert len(launches) == 2, launches
for k, start in enumerate(launches):
    end = next(i for i, e in enumerate(ev) if i > start and e["kind"] == "turn_ended")
    # 턴 끝의 값은 result에서 turn_ended 바로 앞에 나온다: 첫 답의 것은 비용이 없고, 턴 끝의 것은 비용과 contextWindow
    ctx = [(e["payload"]["used"], e["payload"]["size"], "cost" in e["payload"]) for e in ev[start:end] if e["kind"] == "usage_update"]
    assert len(ctx) >= 2 and ctx[0][1:] == (200000, False), (k, "첫 답에서 get_context_usage의 창으로", ctx)
    assert ctx[-1][1:] == (1000000, True), (k, "턴 끝 contextWindow가 이긴다", ctx)
assert not [e for e in ev if e["kind"] == "agent_output" and "get_context_usage" in json.dumps(e)], "답은 이벤트가 되지 않는다"
PY
[ "$(raw_controls "$CX" get_context_usage | sort | uniq -c | tr -s ' ')" = ' 2 porchr None {"detail": "summary"}' ] || fail "띄울 때마다 한 번, summary만: $(raw_controls "$CX" get_context_usage)"
# 이 요청을 모르는 CLI: 오류 답은 조용히 넘기고 지금처럼 턴 끝에 처음 (코어는 자기 환경을 claude에 넘긴다: 다시 띄운다)
"$BIN" stop > /dev/null
export PORCHR_FAKE_OLD_CLI=1
CO="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$CO" "하나" --wait > /dev/null
"$BIN" events "$CO" > "$TMP/ctx-old.jsonl"
python3 -I - "$TMP/ctx-old.jsonl" <<'PY' || fail "모르는 CLI면 지금처럼 (위 오류)"
import json, sys
ev = [json.loads(l) for l in open(sys.argv[1])]
end = next(i for i, e in enumerate(ev) if e["kind"] == "turn_ended")
ctx = [(e["payload"]["size"], "cost" in e["payload"]) for e in ev[:end] if e["kind"] == "usage_update"]
assert ctx == [(1000000, True)], ("창을 모르면 턴 끝(result)에서 처음", ctx)
assert not [e for e in ev if e["kind"] == "agent_output" and "get_context_usage" in json.dumps(e)], "오류 답도 조용히"
PY
"$BIN" stop > /dev/null
unset PORCHR_FAKE_CONTEXT_WINDOW PORCHR_FAKE_OLD_CLI
pass "ctx: 띄울 때 get_context_usage summary로 창 크기 → 새·다시 띄운 프로세스 모두 첫 답부터, 턴 끝 contextWindow가 이긴다, 모르는 CLI는 조용히"

# 구독 사용량 새로 고침 (porchr#14): UI가 세션을 구독할 때(events.subscribe)·usage.get 때 코어가 떠 있는 claude 하나에
# get_usage {skip_behaviors: true}를 묻고 답을 코어 값에 합친다 (쓴 비율 0~100 → 0~1, ISO → 유닉스 초, 답에 없는 창 상태·추가 사용량은 앞 값).
# 에이전트마다 마지막으로 물은 때·마지막 rate_limit 이벤트에서 간격(진짜 30초, 시험은 PORCHR_TEST_USAGE_REFRESH_MS)이 지났을 때만,
# 구독한 세션의 claude가 없으면 떠 있는 다른 claude에, 하나도 없으면 묻지 않는다 (사용량만 위해 띄우지 않는다). 세션 이벤트로는 남기지 않는다
"$BIN" stop > /dev/null
GU_FILE="$TMP/get-usage.json"; rm -f "$GU_FILE"
export PORCHR_TEST_USAGE_REFRESH_MS=1500 PORCHR_FAKE_USAGE_FILE="$USAGE_FILE" PORCHR_FAKE_GET_USAGE_FILE="$GU_FILE"
usage_info 0.31 0.42
G1="$("$BIN" new --cwd "$SANDBOX")"
G2="$("$BIN" new --cwd "$SANDBOX")"
# 가짜 get_usage는 GU_FILE이 없으면 rate_limit_event와 같은 계정 값으로 답한다 (진짜처럼 같은 서버 값)
"$BIN" prompt "$G1" "사용량 하나" --wait > /dev/null
python3 -I - "$PORCHR_SOCKET" > "$TMP/ug-notes.jsonl" <<'PY' &
import json, socket, sys
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1])
buf = b""
while True:
    chunk = s.recv(65536)
    if not chunk:
        break
    buf += chunk
    while b"\n" in buf:
        line, buf = buf.split(b"\n", 1)
        m = json.loads(line)
        if m.get("method") == "usage.changed":
            print(json.dumps(m["params"], ensure_ascii=False), flush=True)
PY
GLISTEN=$!
sleep 0.3
ug_notes() { grep -c . "$TMP/ug-notes.jsonl" || true; }
gu_asks() { raw_controls "$1" get_usage | wc -l | tr -d ' '; }
# 바깥에서 쓴 몫: 5시간 창이 45%로 (풀리는 때는 같다), 7일 창은 같은 값
python3 -I - "$GU_FILE" <<'PY'
import json, sys, time
iso = lambda t: time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(t)) + ".647499+00:00"
win = lambda u, t: {"utilization": u, "resets_at": iso(t), "limit_dollars": None, "used_dollars": None, "remaining_dollars": None, "locked_reason": None}
json.dump({"session": {"total_cost_usd": 0}, "subscription_type": "max", "rate_limits_available": True,
           "rate_limits": {"five_hour": win(45, 1794733800), "seven_day": win(42, 1795021200), "seven_day_opus": None,
                           "extra_usage": {"is_enabled": False, "utilization": None}, "limits": []}, "behaviors": None}, open(sys.argv[1], "w"))
PY
sleep 1.6
BEFORE="$(gu_asks "$G1")"
# 구독한 세션(G2)에는 claude가 없다: 떠 있는 다른 claude(G1)에 묻는다. 답을 기다리지 않고 구독에 답한다
rpc events.subscribe "{\"sessionId\": \"$G2\"}" > /dev/null || fail "events.subscribe"
wait_for '[ "$(ug_notes)" -ge 1 ]' || fail "구독하면 get_usage 값으로 usage.changed: $(cat "$TMP/ug-notes.jsonl")"
[ "$(gu_asks "$G1")" = "$((BEFORE + 1))" ] || fail "G1의 claude에 한 번: $BEFORE → $(gu_asks "$G1")"
[ "$(raw_controls "$G1" get_usage | tail -1)" = 'porchr None {"skip_behaviors": true}' ] || fail "묻는 모양: $(raw_controls "$G1" get_usage | tail -1)"
python3 -I - "$(tail -1 "$TMP/ug-notes.jsonl")" "$G1" <<'PY' || fail "합친 값 (위 오류): $(tail -1 "$TMP/ug-notes.jsonl")"
import json, sys
n, g1 = json.loads(sys.argv[1]), sys.argv[2]
assert (n["agent"], n["sessionId"], n["source"]) == ("claude", g1, "get_usage"), n
rl = n["rateLimit"]
assert (rl["fiveHour"], rl["sevenDay"]) == (0.45, 0.42), rl
# 답에 없는 것은 앞 값 (같은 창·같은 풀리는 때의 상태, 맨 위 상태·추가 사용량)
assert (rl["status"], rl["resetsAt"], rl["limitType"], rl["overageStatus"], rl["overageDisabledReason"], rl["usingOverage"]) == ("allowed", 1794733800, "five_hour", "rejected", "org_level_disabled_until", False), rl
w = {x["name"]: x for x in rl["windows"]}
assert [x["name"] for x in rl["windows"]] == ["five_hour", "seven_day"], rl["windows"]
assert w["five_hour"] == {"name": "five_hour", "utilization": 0.45, "resetsAt": 1794733800, "status": "allowed"}, w
assert w["seven_day"] == {"name": "seven_day", "utilization": 0.42, "resetsAt": 1795021200, "status": "allowed_warning"}, w
PY
# 간격 안의 두 번째 구독·usage.get은 묻지 않는다
rpc events.subscribe "{\"sessionId\": \"$G1\"}" > /dev/null
U="$(rpc usage.get '{}')"
sleep 0.5
[ "$(gu_asks "$G1")" = "$((BEFORE + 1))" ] || fail "간격 안에는 다시 묻지 않는다: $(gu_asks "$G1")"
grep -q '"source": "get_usage"' <<<"$U" || fail "usage.get에 출처: $U"
[ "$(grep 'get_usage' "$TMP/state/sessions/$G1/events.jsonl" | grep -vc '"kind":"agent_launch"')" = 0 ] || fail "get_usage는 세션 이벤트로 남지 않는다 (원본에만, agent_launch의 controlRequests 목록 빼고)"
# usage.get도 계기다: 지금 값을 바로 돌려주고, 새 값은 usage.changed로
python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1])); d["rate_limits"]["five_hour"]["utilization"]=50; json.dump(d, open(sys.argv[1],"w"))' "$GU_FILE"
sleep 1.6
U="$(rpc usage.get '{}')"
grep -q '"fiveHour": 0.45' <<<"$U" || fail "usage.get은 답을 기다리지 않는다: $U"
wait_for '[ "$(ug_notes)" -ge 2 ]' || fail "usage.get 뒤 새 값: $(cat "$TMP/ug-notes.jsonl")"
grep -q '"fiveHour": 0.5,' <<<"$(tail -1 "$TMP/ug-notes.jsonl")" || fail "50%: $(tail -1 "$TMP/ug-notes.jsonl")"
grep -q '"source":"get_usage"' "$TMP/state/usage.json" || fail "usage.json에 출처: $(cat "$TMP/state/usage.json")"
# porchr CLI의 구독(porchr events --follow, porchr prompt --wait)은 묻지 않는다 (사용량을 보는 화면이 아니다)
sleep 1.6
N0="$(gu_asks "$G1")"
"$BIN" events "$G2" --follow > /dev/null 2>&1 &
CLI_FOLLOW=$!
sleep 0.5
kill "$CLI_FOLLOW" 2>/dev/null || true
wait "$CLI_FOLLOW" 2>/dev/null || true
[ "$(gu_asks "$G1")" = "$N0" ] || fail "CLI 구독은 묻지 않는다: $N0 → $(gu_asks "$G1")"
# porchr usage는 물은 답을 기다렸다가 찍는다 (usage.get {wait: true}). 출처도
python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1])); d["rate_limits"]["five_hour"]["utilization"]=55; json.dump(d, open(sys.argv[1],"w"))' "$GU_FILE"
UT="$("$BIN" usage)"
grep -q "five_hour *55%" <<<"$UT" && grep -q "get_usage" <<<"$UT" || fail "porchr usage는 새로 물은 값과 출처: $UT"
[ "$(gu_asks "$G1")" = "$((N0 + 1))" ] || fail "porchr usage가 물었다: $(gu_asks "$G1")"
# 떠 있는 claude가 없으면 묻지 않고 띄우지도 않는다
"$BIN" close "$G1" > /dev/null
wait_for '[ "$(sstate "$G1")" = exited ]' || fail "close 뒤: $(sstate "$G1")"
N1="$(gu_asks "$G1")"; L1="$(grep -c '"kind":"agent_launch"' "$TMP/state/sessions/$G1/events.jsonl")"
sleep 1.6
rpc events.subscribe "{\"sessionId\": \"$G1\"}" > /dev/null
rpc usage.get '{}' > /dev/null
sleep 0.5
[ "$(gu_asks "$G1")" = "$N1" ] && [ "$(grep -c '"kind":"agent_launch"' "$TMP/state/sessions/$G1/events.jsonl")" = "$L1" ] || fail "claude가 없으면 묻지도 띄우지도 않는다"
[ "$(sstate "$G1")" = exited ] || fail "G1은 끝난 그대로: $(sstate "$G1")"
kill "$GLISTEN" 2>/dev/null || true
"$BIN" stop > /dev/null
export PORCHR_TEST_USAGE_REFRESH_MS=3600000
unset PORCHR_FAKE_USAGE_FILE PORCHR_FAKE_GET_USAGE_FILE
pass "구독 사용량 새로 고침: 구독·usage.get 때 떠 있는 claude에 get_usage(간격 안에는 한 번, 다른 세션의 claude도, CLI 구독은 묻지 않는다, 없으면 묻지 않고 띄우지 않는다), 답은 합쳐 usage.changed(출처 get_usage), porchr usage는 답을 기다린다, 세션 이벤트에 없음"

# 에이전트 세션 이어받기·fork. 바깥(터미널)의 Claude Code 세션은 기록 파일을 손으로 쓴다 (진짜 2.1.325 줄 모양을 줄인 것).
# porchr 밖에서 열고 있는 프로세스는 살아 있는 sleep의 pid로 sessions/<pid>.json을 쓴다 (procStart = `LC_ALL=C TZ=UTC ps -o lstart=` 글)
"$BIN" stop > /dev/null 2>&1 || true
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl" PORCHR_FAKE_ARGV_LOG="$TMP/argv-adopt.log"
: > "$PORCHR_FAKE_ARGV_LOG"
printf "$KO" > "$PORCHR_CONFIG"
mkdir -p "$TMP/outside-a/sub" "$TMP/outside-b"
OUTA="$(cd "$TMP/outside-a" && pwd -P)"; OUTB="$(cd "$TMP/outside-b" && pwd -P)"
argv_n() { wc -l < "$PORCHR_FAKE_ARGV_LOG" | tr -d ' '; }
# 바깥 세션 기록 하나: outside_record <id> <시작 폴더> <custom 제목|-> <첫 글> [ai 제목]. 기록 파일 경로를 찍는다
outside_record() {
  python3 -I - "$CLAUDE_CONFIG_DIR" "$@" <<'PY'
import json, os, sys, unicodedata
root, sid, cwd, title, prompt = sys.argv[1:6]
ai = sys.argv[6] if len(sys.argv) > 6 else None
b = unicodedata.normalize("NFC", os.path.realpath(cwd)).encode("utf-16-le")
name = "".join(chr(u) if u < 128 and chr(u).isalnum() else "-" for u in (int.from_bytes(b[i:i + 2], "little") for i in range(0, len(b), 2)))
d = os.path.join(root, "projects", name)
os.makedirs(d, exist_ok=True)
base = {"sessionId": sid, "cwd": cwd, "isSidechain": False, "entrypoint": "cli", "version": "2.1.325", "gitBranch": "main"}
lines = [{"type": "user", "message": {"role": "user", "content": prompt}, "uuid": "u1", "timestamp": "2026-11-15T01:00:00.000Z", "userType": "external", **base},
         {"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": "바깥에서 한 답"}]}, "uuid": "u2", "timestamp": "2026-11-15T01:00:05.000Z", **base}]
if ai:
    lines.append({"type": "ai-title", "aiTitle": ai, "sessionId": sid})
if title != "-":
    lines.append({"type": "custom-title", "customTitle": title, "sessionId": sid})
with open(os.path.join(d, sid + ".jsonl"), "w", encoding="utf-8") as f:
    for l in lines:
        f.write(json.dumps(l, ensure_ascii=False) + "\n")
print(os.path.join(d, sid + ".jsonl"))
PY
}
# porchr 밖에서 열린 프로세스: write_open <pid> <대화 id> <폴더> [procStart를 일부러 틀리게]
write_open() {
  python3 -I - "$CLAUDE_CONFIG_DIR" "$@" <<'PY'
import json, os, subprocess, sys
root, pid, sid, cwd = sys.argv[1:5]
ps = subprocess.run(["ps", "-o", "lstart=", "-p", pid], capture_output=True, text=True, env={**os.environ, "LC_ALL": "C", "TZ": "UTC"}).stdout.strip()
if len(sys.argv) > 5:
    ps = "Thu Jan  1 00:00:00 1970"
d = os.path.join(root, "sessions")
os.makedirs(d, exist_ok=True)
with open(os.path.join(d, pid + ".json"), "w") as f:
    json.dump({"pid": int(pid), "sessionId": sid, "cwd": cwd, "startedAt": 0, "procStart": ps, "version": "2.1.325", "kind": "interactive", "entrypoint": "cli", "status": "idle"}, f)
open(os.path.join(d, pid + ".0123456789abcdef.key"), "w").write("x")
PY
}
A1=aaaaaaaa-0001-4001-8001-000000000001
A2=aaaaaaaa-0002-4002-8002-000000000002
A3=aaaaaaaa-0003-4003-8003-000000000003
A4=aaaaaaaa-0004-4004-8004-000000000004
A5=aaaaaaaa-0005-4005-8005-000000000005
REC_A1="$(outside_record "$A1" "$OUTA" "바깥 세션" "바깥에서 한 질문")"
REC_A2="$(outside_record "$A2" "$OUTA/sub" - "열린 세션의 질문" "열린 세션 자동 제목")"
outside_record "$A3" "$OUTB" "Other Folder Session" "다른 폴더의 질문" > /dev/null
outside_record "$A4" "$OUTB" "같은 이름" "넷째" > /dev/null
outside_record "$A5" "$OUTB" - "다섯째" "같은 이름" > /dev/null
# 못 읽는 기록 하나 (센다), 목록에 넣지 않는 것: uuid가 아닌 이름·하위 폴더·대화 줄 없는 기록
BROKEN_DIR="$(dirname "$REC_A1")"
printf '\377\376 깨진 줄\n' > "$BROKEN_DIR/aaaaaaaa-0006-4006-8006-000000000006.jsonl"
cp "$REC_A1" "$BROKEN_DIR/$A1.jsonl.orphaned-1"
mkdir -p "$BROKEN_DIR/$A1/subagents" && cp "$REC_A1" "$BROKEN_DIR/$A1/subagents/agent-1.jsonl"
echo '{"type":"custom-title","customTitle":"빈 세션","sessionId":"aaaaaaaa-0007-4007-8007-000000000007"}' > "$BROKEN_DIR/aaaaaaaa-0007-4007-8007-000000000007.jsonl"
# porchr가 만든 세션도 목록에 (그 세션이 가진다)
PS1="$("$BIN" new --cwd "$OUTB")"
"$BIN" prompt "$PS1" "porchr에서 한 질문" --wait > /dev/null
LJ="$(cd "$OUTA" && "$BIN" agent-sessions --json)" || fail "agent-sessions --json: $LJ"
python3 -I - "$LJ" "$A1" "$A2" "$OUTA" <<'PY' || fail "agent-sessions 목록 (위 오류): $LJ"
import json, sys
r, a1, a2, outa = json.loads(sys.argv[1]), *sys.argv[2:]
e = {s["agentSessionId"]: s for s in r["sessions"]}
assert sorted(e) == sorted([a1, a2]), ("지금 폴더와 그 아래만", list(e))
assert (e[a1]["cwd"], e[a1]["title"], e[a1]["firstPrompt"], e[a1]["gitBranch"]) == (outa, "바깥 세션", "바깥에서 한 질문", "main"), e[a1]
assert e[a1]["modifiedTs"] > 0 and e[a1].get("createdTs", 1) > 0, e[a1]
assert e[a2]["title"] == "열린 세션 자동 제목" and e[a2]["cwd"] == outa + "/sub", ("custom-title이 없으면 ai-title", e[a2])
assert "porchrSessionId" not in e[a1] and "open" not in e[a1], e[a1]
assert r["skipped"] == 1 and "unreadable" not in r, r
PY
LALL="$("$BIN" agent-sessions --all --json)"
python3 -I - "$LALL" "$A3" "$PS1" "$OUTB" <<'PY' || fail "agent-sessions --all (위 오류): $LALL"
import json, sys
r, a3, ps1, outb = json.loads(sys.argv[1]), *sys.argv[2:]
e = {s["agentSessionId"]: s for s in r["sessions"]}
assert a3 in e, list(e)
assert e[ps1]["porchrSessionId"] == ps1 and e[ps1]["cwd"] == outb and e[ps1]["firstPrompt"] == "porchr에서 한 질문", e[ps1]
assert "open" not in e[ps1], ("porchr가 띄운 claude는 다른 곳에서 열림이 아니다", e[ps1])
ts = [s["modifiedTs"] for s in r["sessions"]]
assert ts == sorted(ts, reverse=True), ts
PY
LT="$(cd "$OUTA" && "$BIN" agent-sessions)"
grep -q "$A1" <<<"$LT" && grep -q '"바깥 세션"' <<<"$LT" && grep -q "바깥에서 한 질문" <<<"$LT" || fail "agent-sessions 글: $LT"
grep -q "건너뛴 기록 1" <<<"$LT" || fail "agent-sessions 글에 건너뛴 수: $LT"
pass "agent-sessions: 지금 폴더와 그 아래(--all이면 모두), 이름(custom → ai)·첫 글·브랜치, porchr가 만든 세션은 가진 세션과 같이, 고친 때가 늦은 것부터, 못 읽는 기록은 센다"

# 이어받기: 새 main(폴더 = 시작 폴더, 이름 = CLI 이름), 맨 앞 agent_session_adopted, 바로 띄워 export_conversation → prior_conversation
P1="$(cd / && "$BIN" new --agent-session "$A1")" || fail "new --agent-session: $P1"
"$BIN" events "$P1" > "$TMP/adopt1.jsonl"
python3 -I - "$TMP/adopt1.jsonl" "$A1" "$OUTA" <<'PY' || fail "이어받은 세션의 이벤트 (위 오류): $(head -c 3000 "$TMP/adopt1.jsonl")"
import json, sys
ev = [json.loads(l) for l in open(sys.argv[1])]
a1, outa = sys.argv[2:]
k = [e["kind"] for e in ev]
assert k[0] == "agent_session_adopted", k
assert ev[0]["payload"] == {"agentSessionId": a1, "cwd": outa, "title": "바깥 세션"}, ev[0]
launch = next(e["payload"] for e in ev if e["kind"] == "agent_launch")
assert next(g["args"] for g in launch["args"] if g["group"] == "session") == ["--resume", a1], launch["args"]
assert launch["resume"] is True and "export_conversation" in launch["controlRequests"], launch
prior = [e["payload"] for e in ev if e["kind"] == "prior_conversation"]
assert len(prior) == 1 and prior[0]["agentSessionId"] == a1, prior
assert prior[0]["text"] == "\n❯ 바깥에서 한 질문\n\n⏺ 바깥에서 한 답\n", prior[0]
assert prior[0]["defaultFilename"].endswith(".txt") and "error" not in prior[0], prior[0]
assert k.index("agent_launch") < k.index("prior_conversation"), k
assert "turn_ended" not in k, ("모델 호출 없음", k)
PY
python3 -I - "$TMP/state/sessions/$P1/session.json" "$A1" "$OUTA" <<'PY' || fail "이어받은 세션 session.json (위 오류)"
import json, sys
m = json.load(open(sys.argv[1]))
assert (m["agentSessionId"], m["started"], m["cwd"]) == (sys.argv[2], True, sys.argv[3]), m
assert (m["title"], m["titleSource"]) == ("바깥 세션", "agent") and "forkAgentSession" not in m and "parentSessionId" not in m, m
PY
grep "$P1" <<<"$("$BIN" ls)" | grep -q '"바깥 세션"' || fail "ls에 이어받은 세션의 이름: $("$BIN" ls)"
grep -q '"subtype":"export_conversation"' "$TMP/state/sessions/$P1/raw.jsonl" || fail "보낸 export_conversation은 원본에"
[ "$(argv_n)" = 2 ] || fail "이어받으면 바로 한 번 띄운다 (앞의 porchr 세션 하나 + 이것): $(cat "$PORCHR_FAKE_ARGV_LOG")"
"$BIN" prompt "$P1" "이어서 묻는다" --wait > "$TMP/adopt-turn.txt"
[ "$(argv_n)" = 2 ] || fail "질문은 쉬던 그 프로세스로"
grep -q "이어서 묻는다" "$REC_A1" || fail "질문은 그 대화(바깥 기록)에 덧붙는다"
"$BIN" stop > /dev/null
"$BIN" prompt "$P1" "다시 띄워 묻는다" --wait > /dev/null
tail -1 "$PORCHR_FAKE_ARGV_LOG" | grep -q -- '"--resume", "'"$A1"'"' || fail "다시 띄우면 그 대화로 --resume: $(tail -1 "$PORCHR_FAKE_ARGV_LOG")"
pass "이어받기: 새 main(폴더 = 시작 폴더, 이름 = CLI 이름), 맨 앞 agent_session_adopted, 바로 띄워 앞 대화(export_conversation 글 그대로), 질문은 그 대화로"

# 이름으로 (CLI와 같게: custom-title, 없으면 ai-title, 대소문자·앞뒤 공백을 보지 않는다), 여럿이면 고르게, 없으면 없다
# 이어받을 때도 --model·--effort는 새 세션처럼 세션 값 (출처 session, 바로 띄울 때 넘긴다)
P3="$("$BIN" new --agent-session "  other FOLDER session " --model opus --effort high)" || fail "이름으로 이어받기: $P3"
[ "$(python3 -I -c 'import json,sys; m=json.load(open(sys.argv[1])); print(m["agentSessionId"], m["cwd"], m.get("model"), m.get("modelOrigin"), m.get("effort"), m.get("effortOrigin"))' "$TMP/state/sessions/$P3/session.json")" = "$A3 $OUTB opus session high session" ] || fail "이름으로 찾은 세션, 고른 모델·effort: $(cat "$TMP/state/sessions/$P3/session.json")"
"$BIN" events "$P3" | python3 -I -c '
import json, sys
l = [e["payload"] for e in map(json.loads, sys.stdin) if e["kind"] == "agent_launch"][-1]
got = [[a["group"], a["args"], a.get("origin")] for a in l["args"] if a["group"] in ("model", "effort")]
assert l["resume"] is True and got == [["model", ["--model", "opus"], "session"], ["effort", ["--effort", "high"], "session"]], (l["resume"], got)' || fail "이어받아 띄울 때 고른 모델·effort"
set +e
"$BIN" new --agent-session "같은 이름" > /dev/null 2> "$TMP/amb.err"; AC=$?
"$BIN" new --agent-session aaaaaaaa-9999-4999-8999-999999999999 > /dev/null 2> "$TMP/nf.err"; NC=$?
"$BIN" new --agent-session "없는 이름" > /dev/null 2> "$TMP/nf2.err"; NC2=$?
set -e
[ "$AC" = 1 ] && grep -q "$A4" "$TMP/amb.err" && grep -q "$A5" "$TMP/amb.err" && grep -q "$OUTB" "$TMP/amb.err" || fail "이름이 여럿이면 id (폴더, 고친 때) 줄: $(cat "$TMP/amb.err")"
[ "$NC" = 1 ] && [ "$NC2" = 1 ] && grep -q "없다" "$TMP/nf.err" && grep -q "없다" "$TMP/nf2.err" || fail "없는 id·이름: $(cat "$TMP/nf.err" "$TMP/nf2.err")"
pass "이어받기 이름으로: custom → ai 제목, 대소문자·앞뒤 공백 무시, 여럿이면 id (폴더, 고친 때), 없으면 없다. --model·--effort는 세션 값으로 띄울 때 넘긴다"

# 한 에이전트 세션은 porchr 세션 하나에만: 이미 가진 세션이 있으면 그 세션 id (종료 코드 3), 아무것도 만들지 않는다
NS="$("$BIN" ls | wc -l)"
set +e; TK="$("$BIN" new --agent-session "$A1" 2> "$TMP/taken.err")"; TC=$?; set -e
[ "$TC" = 3 ] && [ "$TK" = "$P1" ] && grep -q "$P1" "$TMP/taken.err" || fail "taken: 종료 코드 3과 그 세션 id ($TC, $TK, $(cat "$TMP/taken.err"))"
[ "$("$BIN" ls | wc -l)" = "$NS" ] || fail "taken이면 만들지 않는다"
python3 -I -c 'import json,sys; e={s["agentSessionId"]:s for s in json.loads(sys.argv[1])["sessions"]}; assert e[sys.argv[2]]["porchrSessionId"]==sys.argv[3], e[sys.argv[2]]' \
  "$(cd "$OUTA" && "$BIN" agent-sessions --json)" "$A1" "$P1" || fail "목록에 가진 porchr 세션"
pass "taken: 이미 가진 porchr 세션 id (종료 코드 3), 아무것도 만들지 않는다, 목록에 가진 세션"

# 다른 곳에서 열려 있으면 잇지 않는다 (종료 코드 4, pid) → --fork. 죽은 pid·다른 procStart의 남은 파일은 열림이 아니다
sleep 600 & SLEEPER=$!
sleep 600 & SLEEPER2=$!
trap 'kill "$SLEEPER" "$SLEEPER2" 2>/dev/null || true; cleanup' EXIT
write_open "$SLEEPER" "$A2" "$OUTA/sub"
write_open 999999 "$A3" "$OUTB"
write_open "$SLEEPER2" "$A3" "$OUTB" stale
python3 -I - "$(cd "$OUTA" && "$BIN" agent-sessions --json)" "$A2" "$SLEEPER" "$OUTA/sub" "$A1" <<'PY' || fail "목록의 열림 (위 오류)"
import json, sys
r, a2, pid, cwd, a1 = json.loads(sys.argv[1]), *sys.argv[2:]
e = {s["agentSessionId"]: s for s in r["sessions"]}
assert e[a2]["open"] == {"pid": int(pid), "kind": "interactive", "entrypoint": "cli", "cwd": cwd}, e[a2]
assert "open" not in e[a1], ("porchr가 띄운 claude(sessions/<pid>.json이 있다)는 뺀다", e[a1])
PY
python3 -I -c 'import json,sys; e={s["agentSessionId"]:s for s in json.loads(sys.argv[1])["sessions"]}; assert "open" not in e[sys.argv[2]], e[sys.argv[2]]' \
  "$("$BIN" agent-sessions --all --json)" "$A3" || fail "죽은 pid·procStart가 다른 파일은 열림이 아니다"
NS="$("$BIN" ls | wc -l)"
set +e; "$BIN" new --agent-session "$A2" > "$TMP/open.out" 2> "$TMP/open.err"; OC=$?; set -e
[ "$OC" = 4 ] && grep -q "$SLEEPER" "$TMP/open.err" && grep -q -- "--fork" "$TMP/open.err" || fail "열려 있으면 종료 코드 4, pid와 고를 것: $OC $(cat "$TMP/open.err")"
[ "$("$BIN" ls | wc -l)" = "$NS" ] || fail "열려 있으면 만들지 않는다"
N0="$(argv_n)"
F1="$("$BIN" new --agent-session "$A2" --fork)" || fail "--fork: $F1"
"$BIN" events "$F1" > "$TMP/fork-adopt.jsonl"
python3 -I - "$TMP/fork-adopt.jsonl" "$A2" "$OUTA/sub" "$F1" <<'PY' || fail "fork로 이어받은 세션의 이벤트 (위 오류)"
import json, sys
ev = [json.loads(l) for l in open(sys.argv[1])]
a2, cwd, f1 = sys.argv[2:]
assert ev[0]["kind"] == "agent_session_adopted" and ev[0]["payload"] == {"agentSessionId": a2, "cwd": cwd, "fork": True, "title": "열린 세션 자동 제목"}, ev[0]
launch = next(e["payload"] for e in ev if e["kind"] == "agent_launch")
assert next(g["args"] for g in launch["args"] if g["group"] == "session") == ["--resume", a2, "--fork-session", "--session-id", f1], launch["args"]
prior = next(e["payload"] for e in ev if e["kind"] == "prior_conversation")
assert prior["agentSessionId"] == a2 and prior["text"] == "\n❯ 열린 세션의 질문\n\n⏺ 바깥에서 한 답\n", prior
PY
python3 -I -c 'import json,sys; m=json.load(open(sys.argv[1])); assert m["forkAgentSession"]==sys.argv[2] and "agentSessionId" not in m and m["started"], m' \
  "$TMP/state/sessions/$F1/session.json" "$A2" || fail "fork할 차례: forkAgentSession, agentSessionId는 아직 없다"
[ "$(argv_n)" = "$((N0 + 1))" ] || fail "fork로 이어받아도 바로 띄운다"
NS="$("$BIN" ls | wc -l)"
"$BIN" prompt "$F1" "fork에서 묻는다" --wait > /dev/null
[ "$(argv_n)" = "$((N0 + 1))" ] || fail "질문은 쉬던 fork 프로세스로"
python3 -I -c 'import json,sys; m=json.load(open(sys.argv[1])); assert m["agentSessionId"]==sys.argv[2] and "forkAgentSession" not in m, m' \
  "$TMP/state/sessions/$F1/session.json" "$F1" || fail "fork한 대화의 첫 턴 끝: forkAgentSession을 지우고 그 대화를 잇는다"
[ "$("$BIN" ls | wc -l)" = "$NS" ] || fail "fork한 대화의 첫 턴 끝은 가르지 않는다 (/clear가 아니다)"
grep -q "fork에서 묻는다" "$REC_A2" && fail "fork는 원래 대화에 쓰지 않는다"
REC_F1="$(find "$CLAUDE_CONFIG_DIR/projects" -name "$F1.jsonl")"
grep -q "열린 세션의 질문" "$REC_F1" && grep -q "fork에서 묻는다" "$REC_F1" || fail "fork한 대화는 앞 대화를 이어받았다"
pass "다른 곳에서 열림: 종료 코드 4(pid, --fork), 만들지 않는다 → --fork: --resume A --fork-session --session-id <새 세션>, 앞 대화, 첫 턴 끝에 가르지 않고 그 대화를 잇는다"

# 이어받은 뒤에도 다시 띄울 때마다: 다른 곳에서 열려 있으면 AGENT_SESSION_OPEN (띄우지 않는다), 닫으면 다시 된다
"$BIN" stop > /dev/null
write_open "$SLEEPER2" "$A1" "$OUTA"
N0="$(argv_n)"
set +e; "$BIN" prompt "$P1" "열려 있는데 묻는다" > "$TMP/open-prompt.out" 2>&1; PC=$?; set -e
[ "$PC" != 0 ] && grep -q "$SLEEPER2" "$TMP/open-prompt.out" && grep -q "fork" "$TMP/open-prompt.out" || fail "열려 있으면 질문이 실패한다 (pid, fork): $(cat "$TMP/open-prompt.out")"
[ "$(argv_n)" = "$N0" ] || fail "열려 있으면 띄우지 않는다"
"$BIN" events "$P1" --text | tail -3 | grep -q "$SLEEPER2" || fail "세션에도 오류 글: $("$BIN" events "$P1" --text | tail -3)"
kill "$SLEEPER2"; wait "$SLEEPER2" 2>/dev/null || true
"$BIN" prompt "$P1" "닫은 뒤 묻는다" --wait > /dev/null || fail "닫으면 다시 된다"
pass "다시 띄울 때도: 다른 곳에서 열려 있으면 AGENT_SESSION_OPEN(pid, fork), 띄우지 않는다, 닫으면 된다"

# porchr의 claude가 떠 있어도 보낼 때마다 (Claude Code는 떠 있는 대화를 터미널에서 다시 열어도 막지 않는다).
# 열려 있으면 보내지 않고, 떠 있는 claude는 그대로, 닫으면 같은 프로세스로 보낸다
sleep 600 & SLEEPER3=$!
trap 'kill "$SLEEPER" "$SLEEPER3" 2>/dev/null || true; cleanup' EXIT
write_open "$SLEEPER3" "$A1" "$OUTA"
N0="$(argv_n)"
set +e; "$BIN" prompt "$P1" "떠 있는데 바깥에서도 열렸다" > "$TMP/open-live.out" 2>&1; PC=$?; set -e
[ "$PC" != 0 ] && grep -q "보내지 않았다" "$TMP/open-live.out" && grep -q "$SLEEPER3" "$TMP/open-live.out" && grep -q "fork" "$TMP/open-live.out" || fail "떠 있어도 열려 있으면 보내지 않는다 (pid, fork): $(cat "$TMP/open-live.out")"
EVT="$("$BIN" events "$P1" --text)"
grep -q "떠 있는데 바깥에서도 열렸다" <<<"$EVT" && fail "보내지 않았으니 질문 글이 없다"
tail -3 <<<"$EVT" | grep -q "보내지 않았다" || fail "세션에도 오류 글: $(tail -3 <<<"$EVT")"
kill "$SLEEPER3"; wait "$SLEEPER3" 2>/dev/null || true
"$BIN" prompt "$P1" "바깥을 닫은 뒤" --wait > /dev/null || fail "닫으면 보낸다"
[ "$(argv_n)" = "$N0" ] || fail "떠 있던 claude 그대로 (다시 띄우지 않는다)"
trap 'kill "$SLEEPER" 2>/dev/null || true; cleanup' EXIT
pass "떠 있어도 보낼 때마다: 다른 곳에서 열려 있으면 보내지 않는다(pid, fork), 떠 있는 claude 그대로, 닫으면 같은 프로세스로"

# 떠 있는 동안 바깥(터미널, entrypoint cli)에서 그 대화에 턴을 더했다: 떠 있는 claude는 기록을 다시 읽지 않으니, 보내기 전에 쉬던 claude를
# 이어 가기로 다시 띄운다 (한 번만, 그 뒤로는 같은 프로세스). porchr 쪽 줄(sdk-cli)만 늘면 다시 띄우지 않는다
N0="$(argv_n)"
python3 -I -c 'import json,sys; open(sys.argv[1],"a").write(json.dumps({"type":"user","message":{"role":"user","content":"바깥에서 더한 턴"},"entrypoint":"cli","sessionId":sys.argv[2],"uuid":"outside-1"})+"\n")' "$REC_A1" "$A1"
"$BIN" prompt "$P1" "바깥 턴 뒤에 묻는다" --wait > /dev/null || fail "바깥 턴 뒤에도 보낸다"
[ "$(argv_n)" = "$((N0 + 1))" ] || fail "바깥 턴이 있으면 다시 띄운다: $(argv_n) (전 $N0)"
tail -1 "$PORCHR_FAKE_ARGV_LOG" | grep -qF -- "\"--resume\", \"$A1\"" || fail "이어 가기로 다시 띄운다: $(tail -1 "$PORCHR_FAKE_ARGV_LOG")"
"$BIN" prompt "$P1" "그 뒤의 질문" --wait > /dev/null
[ "$(argv_n)" = "$((N0 + 1))" ] || fail "다시 띄운 뒤로는 같은 프로세스 (porchr 쪽 줄만 늘었다)"
grep -q "쉬던 에이전트를 다시 띄운다" "$TMP/state/logs/core.log" || fail "코어 기록에 다시 띄운 까닭"
# 새로 연 대화도 (띄울 때 기록이 없었다: 처음부터 본다)
FR="$("$BIN" new --cwd "$OUTA")"
"$BIN" prompt "$FR" "새 대화의 첫 질문" --wait > /dev/null
N0="$(argv_n)"
REC_FR="$(find "$CLAUDE_CONFIG_DIR/projects" -name "$FR.jsonl")"
[ -n "$REC_FR" ] || fail "새 대화의 기록"
python3 -I -c 'import json,sys; open(sys.argv[1],"a").write(json.dumps({"type":"assistant","message":{"role":"assistant","content":"바깥 답"},"entrypoint":"cli"})+"\n")' "$REC_FR"
"$BIN" prompt "$FR" "바깥 뒤" --wait > /dev/null
[ "$(argv_n)" = "$((N0 + 1))" ] && tail -1 "$PORCHR_FAKE_ARGV_LOG" | grep -qF -- "\"--resume\", \"$FR\"" || fail "새 대화도 바깥 턴이 있으면 이어 가기로 다시 띄운다"
# fork한 대화는 앞 대화의 줄을 그 entrypoint째(터미널 대화면 cli) 베껴 만든다: 그것을 바깥 턴으로 보지 않는다 (같은 프로세스로 둘째 질문)
FK="$("$BIN" fork "$P1")" || fail "porchr fork: $FK"
N0="$(argv_n)"
"$BIN" prompt "$FK" "fork 첫 질문" --wait > /dev/null
"$BIN" prompt "$FK" "fork 둘째 질문" --wait > /dev/null
[ "$(argv_n)" = "$((N0 + 1))" ] || fail "fork는 첫 턴 끝 뒤부터 본다: 베낀 앞 대화 줄로 다시 띄우지 않는다 ($(argv_n), 전 $N0)"
pass "떠 있는 동안 바깥에서 더한 턴: 보내기 전에 이어 가기로 다시 띄운다(한 번, 새 대화도), porchr 쪽 줄만 늘면 그대로, fork가 베낀 줄은 바깥 턴이 아니다"

# porchr 세션 fork (session.fork): 같은 폴더의 새 main, 띄우지 않는다, 다음 질문 때 --resume A --fork-session --session-id B,
# 첫 턴 끝에 가르지 않는다, 서로를 가리키는 session_forked, 이름은 앞 세션 이름
"$BIN" stop > /dev/null
N0="$(argv_n)"
Q1="$("$BIN" fork "${P1:0:8}")" || fail "porchr fork: $Q1"
[ "$(argv_n)" = "$N0" ] || fail "fork한 세션은 띄우지 않는다"
python3 -I - "$TMP/state/sessions/$Q1/session.json" "$P1" "$A1" "$OUTA" <<'PY' || fail "fork한 세션 session.json (위 오류)"
import json, sys
m = json.load(open(sys.argv[1]))
p1, a1, outa = sys.argv[2:]
assert (m["forkedFrom"], m["forkAgentSession"], m["cwd"], m["started"]) == (p1, a1, outa, True) and "agentSessionId" not in m, m
assert (m["title"], m["titleSource"], m["titleAsked"]) == ("바깥 세션", "agent", False), ("이름은 앞 세션 이름, 첫 질문 때 CLI 제목을 다시 묻는다", m)
PY
head -1 <<<"$("$BIN" events "$Q1")" | grep -q '"kind":"session_forked".*"forkedFrom":"'"$P1"'"' || fail "새 세션 맨 앞에 session_forked: $("$BIN" events "$Q1" | head -2)"
"$BIN" events "$P1" | tail -1 | grep -q '"kind":"session_forked".*"forkedTo":"'"$Q1"'"' || fail "앞 세션 끝에 session_forked: $("$BIN" events "$P1" | tail -1)"
NS="$("$BIN" ls | wc -l)"
"$BIN" prompt "$Q1" "fork한 세션에서 묻는다" --wait > /dev/null
tail -1 "$PORCHR_FAKE_ARGV_LOG" | grep -q -- '"--resume", "'"$A1"'", "--fork-session", "--session-id", "'"$Q1"'"' || fail "첫 질문 때 fork로: $(tail -1 "$PORCHR_FAKE_ARGV_LOG")"
python3 -I -c 'import json,sys; m=json.load(open(sys.argv[1])); assert m["agentSessionId"]==sys.argv[2] and "forkAgentSession" not in m, m' \
  "$TMP/state/sessions/$Q1/session.json" "$Q1" || fail "첫 턴 끝: forkAgentSession을 지운다"
[ "$("$BIN" ls | wc -l)" = "$NS" ] || fail "fork한 대화의 첫 턴 끝은 가르지 않는다"
grep -q "fork한 세션에서 묻는다" "$REC_A1" && fail "fork는 앞 대화에 쓰지 않는다"
"$BIN" stop > /dev/null
"$BIN" prompt "$Q1" "다시 띄워 묻는다" --wait > /dev/null
tail -1 "$PORCHR_FAKE_ARGV_LOG" | grep -q -- '"--resume", "'"$Q1"'"' || fail "그 뒤로는 fork한 대화를 잇는다: $(tail -1 "$PORCHR_FAKE_ARGV_LOG")"
pass "session.fork: 새 main(같은 폴더, 앞 세션 이름), 띄우지 않는다, 서로를 가리키는 session_forked, 첫 질문 때 fork, 첫 턴 끝에 가르지 않는다, 그 뒤로는 그 대화"

# 첫 턴 전에 끝나면 다시 fork (B 기록이 없다): 질문 없이 띄웠다(권한 모드 바꾸기) 닫은 뒤 질문
Q2="$("$BIN" fork "$P1")"
rpc session.permission_mode.set '{"sessionId":"'"$Q2"'","mode":"plan"}' > /dev/null || fail "질문 없이 띄우기"
"$BIN" close "$Q2"
"$BIN" prompt "$Q2" "닫은 뒤 첫 질문" --wait > /dev/null
[ "$(grep -c -- '"--fork-session", "--session-id", "'"$Q2"'"' "$PORCHR_FAKE_ARGV_LOG")" = 2 ] || fail "첫 턴 전에 끝났으면 다시 fork: $(grep "$Q2" "$PORCHR_FAKE_ARGV_LOG")"
# 아직 대화가 없는 세션은 fork하지 못한다
N1="$("$BIN" new --cwd "$OUTB")"
set +e; "$BIN" fork "$N1" > /dev/null 2> "$TMP/fork-none.err"; FC=$?; set -e
[ "$FC" = 1 ] && grep -q "대화가 없" "$TMP/fork-none.err" || fail "대화가 없는 세션의 fork: $FC $(cat "$TMP/fork-none.err")"
pass "fork: 첫 턴 전에 끝나면 다시 fork, 대화가 없는 세션은 fork하지 않는다"

# 출처 (porchr#10): 이어받은 세션은 adoptedFrom(이벤트 agent_session_adopted의 값에서 폴더를 뺀 것), fork한 세션은 forkedFrom, 앞 세션은
# forkedTo(연 차례, 늘면 앞 세션의 sessions.changed). fork로 이어받은 세션은 첫 턴 끝에 forkAgentSession이 지워져도 남는다. fork한 세션을
# 지워도 앞 세션의 forkedTo에서 빼지 않는다. 다른 새 세션은 출처가 없다. 코어가 쓴 session.json에는 originsFilled
# 듣는 연결: 코어는 연결을 받자마자 목록 알림을 구독한다. 요청 하나의 답을 받은 뒤 ready 파일을 쓴다 (셸은 그것을 기다린다)
rm -f "$TMP/forked-to.ready"
python3 -I - "$PORCHR_SOCKET" "$P1" "$TMP/forked-to.ready" > "$TMP/forked-to.txt" <<'PY' &
import json, socket, sys
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.settimeout(15)
s.sendall((json.dumps({"jsonrpc": "2.0", "id": 1, "method": "session.list", "params": {}}) + "\n").encode())
buf = b""
while True:
    chunk = s.recv(65536)
    if not chunk:
        sys.exit(1)
    buf += chunk
    while b"\n" in buf:
        line, buf = buf.split(b"\n", 1)
        m = json.loads(line)
        if m.get("id") == 1:
            open(sys.argv[3], "w").write("ready")
        if m.get("method") == "sessions.changed" and m["params"]["sessionId"] == sys.argv[2] and len(m["params"].get("forkedTo", [])) == 4:
            print(json.dumps(m["params"]["forkedTo"]), flush=True)
            sys.exit(0)
PY
LISTEN=$!
for _ in $(seq 1 100); do [ -s "$TMP/forked-to.ready" ] && break; sleep 0.05; done
[ -s "$TMP/forked-to.ready" ] || fail "목록 알림을 듣는 연결이 붙지 못했다"
Q3="$("$BIN" fork "$P1")" || fail "porchr fork: $Q3"
wait "$LISTEN" || fail "fork하면 앞 세션의 sessions.changed에 forkedTo가 는다: $(cat "$TMP/forked-to.txt")"
[ "$(cat "$TMP/forked-to.txt")" = "[\"$FK\", \"$Q1\", \"$Q2\", \"$Q3\"]" ] || fail "sessions.changed의 forkedTo (연 차례): $(cat "$TMP/forked-to.txt")"
"$BIN" rm "$Q3" > /dev/null || fail "fork한 세션 지우기"
origins_check() {  # session.list의 출처 칸이 이 장면의 값인가 (그대로면 0)
  python3 -I - "$(rpc session.list '{}')" "$P1" "$A1" "$F1" "$A2" "$P3" "$A3" "$FK" "$Q1" "$Q2" "$Q3" "$N1" <<'PY'
import json, sys
by = {s["sessionId"]: s for s in json.loads(sys.argv[1])}
p1, a1, f1, a2, p3, a3, fk, q1, q2, q3, n1 = sys.argv[2:]
o = lambda i: {k: by[i][k] for k in ("adoptedFrom", "forkedFrom", "forkedTo") if k in by[i]}
assert q3 not in by, "지운 세션"
assert o(p1) == {"adoptedFrom": {"agentSessionId": a1, "title": "바깥 세션"}, "forkedTo": [fk, q1, q2, q3]}, ("이어받기, 지운 세션도 forkedTo에", o(p1))
assert o(f1) == {"adoptedFrom": {"agentSessionId": a2, "fork": True, "title": "열린 세션 자동 제목"}}, ("fork로 이어받기: 첫 턴 끝 뒤에도", o(f1))
assert o(p3) == {"adoptedFrom": {"agentSessionId": a3, "title": "Other Folder Session"}}, ("이름으로 이어받기", o(p3))
assert o(q1) == {"forkedFrom": p1} and o(fk) == {"forkedFrom": p1}, ("fork한 세션은 앞 세션의 adoptedFrom을 잇지 않는다", o(q1), o(fk))
assert o(n1) == {}, o(n1)
PY
}
origins_check || fail "session.list의 출처 (위 오류)"
python3 -I - "$TMP/state/sessions" "$P1" "$F1" "$Q1" "$N1" "$A1" <<'PY' || fail "session.json의 출처 (위 오류)"
import json, os, sys
root, p1, f1, q1, n1, a1 = sys.argv[1:]
m = lambda i: json.load(open(os.path.join(root, i, "session.json")))
assert all(m(i).get("originsFilled") is True for i in (p1, f1, q1, n1)), [m(i).get("originsFilled") for i in (p1, f1, q1, n1)]
assert m(p1)["adoptedFrom"] == {"agentSessionId": a1, "title": "바깥 세션"} and len(m(p1)["forkedTo"]) == 4, m(p1)
PY
pass "출처: 이어받기·fork로 이어받기 adoptedFrom(첫 턴 끝 뒤에도), fork forkedFrom·앞 세션 forkedTo(연 차례, sessions.changed, 지워도 남는다), session.json에 originsFilled"

# 옛 세션 (porchr#10): 출처 칸이 없는 session.json(그 칸을 모르는 코어가 쓴 것)은 코어가 열 때 이벤트에서 한 번 채운다. 다음에는 다시 읽지 않는다
"$BIN" stop > /dev/null
strip_origins() {
  python3 -I - "$TMP/state/sessions" "$@" <<'PY'
import json, os, sys
for sid in sys.argv[2:]:
    p = os.path.join(sys.argv[1], sid, "session.json")
    m = json.load(open(p))
    for k in ("adoptedFrom", "forkedTo", "originsFilled"):
        m.pop(k, None)
    json.dump(m, open(p, "w"), ensure_ascii=False, indent=2)
PY
}
filled_logs() { grep -c "이벤트에서 출처를 살폈다" "$TMP/state/logs/core.log" || true; }
strip_origins "$P1" "$F1" "$P3" "$FK" "$Q1" "$N1"
L0="$(filled_logs)"
"$BIN" ls > /dev/null
origins_check || fail "옛 session.json을 열면 이벤트에서 채운다 (위 오류)"
[ "$(filled_logs)" = "$((L0 + 1))" ] || fail "살폈다는 코어 기록 한 줄: $(grep "출처를" "$TMP/state/logs/core.log")"
# 살핀 수와 출처가 있던 수 (P1·F1·P3은 이어받았다, FK·Q1은 forkedFrom뿐, N1은 없다)
grep "이벤트에서 출처를 살폈다" "$TMP/state/logs/core.log" | tail -1 | grep -q "옛 세션 6개의 .*출처가 있던 세션 3개" || fail "살핀 세션 수·출처가 있던 수: $(grep "출처를" "$TMP/state/logs/core.log" | tail -1)"
python3 -I -c 'import json,sys; m=json.load(open(sys.argv[1])); assert m["originsFilled"] is True and len(m["forkedTo"]) == 4 and m["adoptedFrom"]["agentSessionId"] == sys.argv[2], m' \
  "$TMP/state/sessions/$P1/session.json" "$A1" || fail "채운 것을 session.json에 쓴다"
# 다시 띄워도 이벤트를 다시 읽지 않는다: 이벤트에 fork 하나를 덧붙여도 그대로. 칸이 또 빠지면(옛 코어가 다시 썼다) 그때 다시 채운다
"$BIN" stop > /dev/null
FAKE_TO=ffffffff-0001-4001-8001-000000000001
python3 -I - "$TMP/state/sessions/$P1/events.jsonl" "$P1" "$FAKE_TO" <<'PY'
import json, sys
path, sid, to = sys.argv[1:]
last = json.loads(open(path).read().splitlines()[-1])["seq"]
# 코어가 쓰는 모양 그대로 (serde_json: 띄어쓰기 없이)
open(path, "a").write(json.dumps({"seq": last + 1, "sessionId": sid, "ts": 1, "kind": "session_forked", "payload": {"forkedTo": to}}, separators=(",", ":")) + "\n")
PY
"$BIN" ls > /dev/null
origins_check || fail "originsFilled면 다시 읽지 않는다 (위 오류)"
[ "$(filled_logs)" = "$((L0 + 1))" ] || fail "다시 띄우면 채우지 않는다"
"$BIN" stop > /dev/null
strip_origins "$P1"
"$BIN" ls > /dev/null
python3 -I -c 'import json,sys; t=[s for s in json.loads(sys.argv[1]) if s["sessionId"]==sys.argv[2]][0]["forkedTo"]; assert t[-1]==sys.argv[3] and len(t)==5, t' \
  "$(rpc session.list '{}')" "$P1" "$FAKE_TO" || fail "칸이 또 빠지면 다시 채운다"
pass "옛 세션: 출처 칸이 없으면 열 때 이벤트(agent_session_adopted·session_forked)에서 한 번 채워 session.json에 쓴다, 다음에는 다시 읽지 않는다"

# 기록이 없으면(CLI가 지웠다) 띄우기 전에 AGENT_SESSION_MISSING: 띄우지 않고 같은 글을 세션에도. fork도 같다
S9="$("$BIN" new --cwd "$OUTB")"
"$BIN" prompt "$S9" "지워질 대화" --wait > /dev/null
"$BIN" stop > /dev/null
rm "$(find "$CLAUDE_CONFIG_DIR/projects" -name "$S9.jsonl")"
N0="$(argv_n)"
set +e; "$BIN" prompt "$S9" "다시 묻는다" > "$TMP/missing.out" 2>&1; MC=$?; set -e
[ "$MC" = 1 ] && grep -q "30일" "$TMP/missing.out" && grep -q "새 세션에서" "$TMP/missing.out" || fail "기록이 없으면 MISSING (30일, 새 세션에서): $(cat "$TMP/missing.out")"
[ "$(argv_n)" = "$N0" ] || fail "기록이 없으면 띄우지 않는다"
"$BIN" events "$S9" --text | tail -2 | grep -q "30일" || fail "세션에도 같은 글"
set +e; "$BIN" fork "$S9" > /dev/null 2> "$TMP/fork-missing.err"; FC=$?; set -e
[ "$FC" = 1 ] && grep -q "30일" "$TMP/fork-missing.err" || fail "기록이 없는 세션의 fork: $(cat "$TMP/fork-missing.err")"
# 기록 폴더를 읽지 못하면(모름) 그대로 띄운다: CLI가 알린 글이 지금처럼 보인다
mv "$CLAUDE_CONFIG_DIR/projects" "$CLAUDE_CONFIG_DIR/projects.away"
"$BIN" prompt "$S9" "모르면 띄운다" --wait > "$TMP/unknown.txt" 2>&1 || true
mv "$CLAUDE_CONFIG_DIR/projects.away" "$CLAUDE_CONFIG_DIR/projects"
[ "$(argv_n)" = "$((N0 + 1))" ] || fail "기록을 모르면 띄운다"
grep -q "No conversation found with session ID: $S9" "$TMP/unknown.txt" || fail "CLI의 글 그대로: $(cat "$TMP/unknown.txt")"
"$BIN" stop > /dev/null
kill "$SLEEPER" 2>/dev/null || true; wait "$SLEEPER" 2>/dev/null || true
trap cleanup EXIT
pass "기록이 없으면 띄우기 전에 MISSING(30일·새 세션에서, 세션에도), fork도, 기록을 모르면 띄우고 CLI 글이 그대로 보인다"

# 기록을 읽지 못하면 id와 시작 폴더(--cwd)로 이어받는다: 그 폴더의 세션, --resume <id> (대화가 없으면 CLI가 알린다).
# 폴더가 없으면 --cwd를 알리는 오류, 이름으로는 안 된다. 기록에서 찾으면 --cwd는 쓰지 않는다
A8=aaaaaaaa-0008-4008-8008-000000000008
mv "$CLAUDE_CONFIG_DIR/projects" "$CLAUDE_CONFIG_DIR/projects.away"
"$BIN" agent-sessions --all > /dev/null 2> "$TMP/unreadable.err" || true
grep -q -- "--cwd" "$TMP/unreadable.err" || fail "목록을 못 읽으면 id와 폴더로 된다는 글: $(cat "$TMP/unreadable.err")"
set +e
"$BIN" new --agent-session "$A8" > /dev/null 2> "$TMP/nocwd.err"; NC=$?
"$BIN" new --agent-session "바깥 세션" --cwd "$OUTB" > /dev/null 2> "$TMP/name-cwd.err"; NN=$?
set -e
[ "$NC" = 1 ] && grep -q -- "--cwd" "$TMP/nocwd.err" || fail "폴더 없이 id만: --cwd를 알린다 ($NC): $(cat "$TMP/nocwd.err")"
[ "$NN" = 1 ] || fail "기록을 못 읽으면 이름으로는 이어받지 않는다"
N0="$(argv_n)"
P8="$(cd / && "$BIN" new --agent-session "$A8" --cwd "$OUTB")" || fail "id와 --cwd로 이어받기: $P8"
mv "$CLAUDE_CONFIG_DIR/projects.away" "$CLAUDE_CONFIG_DIR/projects"
[ "$(argv_n)" = "$((N0 + 1))" ] && tail -1 "$PORCHR_FAKE_ARGV_LOG" | grep -q -- '"--resume", "'"$A8"'"' || fail "--resume <id>로 띄운다: $(tail -1 "$PORCHR_FAKE_ARGV_LOG")"
python3 -I - "$TMP/state/sessions/$P8/session.json" "$("$BIN" events "$P8")" "$A8" "$OUTB" <<'PY' || fail "id와 폴더로 이어받은 세션 (위 오류)"
import json, sys
m = json.load(open(sys.argv[1]))
ev = [json.loads(l) for l in sys.argv[2].splitlines()]
a8, outb = sys.argv[3:]
assert (m["cwd"], m["agentSessionId"], m["started"]) == (outb, a8, True) and "title" not in m, m
assert ev[0]["kind"] == "agent_session_adopted" and ev[0]["payload"] == {"agentSessionId": a8, "cwd": outb}, ev[0]
prior = next(e["payload"] for e in ev if e["kind"] == "prior_conversation")
assert "error" in prior and "text" not in prior, ("대화가 없으니 CLI가 끝났다: 받지 못한 까닭", prior)
PY
P1B="$("$BIN" new --agent-session "$A2" --fork --cwd "$OUTB")" || fail "기록에서 찾으면: $P1B"
[ "$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["cwd"])' "$TMP/state/sessions/$P1B/session.json")" = "$OUTA/sub" ] || fail "기록에서 찾으면 --cwd는 쓰지 않는다"
"$BIN" stop > /dev/null
pass "기록을 못 읽으면 id와 --cwd로 이어받는다(--resume <id>, CLI가 알린다), 폴더가 없으면 --cwd를 알리고, 이름은 안 된다, 기록에서 찾으면 --cwd는 쓰지 않는다"

# 세션 지우기를 뒤에서 (porchr#25·#11): session.delete는 지우는 중(deleting)으로 표시하고 바로 답한다. 뒤 작업이 claude를 닫고(여럿을 같이
# 기다린다) 휴지통으로 옮긴 뒤 sessions.removed(옮긴 곳). 지우는 동안 목록에 deleting, 질문·보내기·이어받기·fork·권한 모드 바꾸기·
# 다시 지우기는 SESSION_DELETING(1033). porchr rm은 다 지울 때까지 기다린다. 지우다 코어가 죽으면 다음에 뜰 때 마저 지운다
"$BIN" stop > /dev/null
# 가짜 claude가 입력이 닫힌 뒤 3초 있다가 끝난다 (진짜 claude도 닫는 데 몇 초 걸릴 수 있다)
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl" PORCHR_FAKE_DELAY=0.002 PORCHR_FAKE_EXIT_DELAY=3
DS=()
for i in 1 2 3 4; do DS+=("$("$BIN" new --cwd "$SANDBOX")"); done
for s in "${DS[@]}"; do "$BIN" prompt "$s" "지울 세션" --wait > /dev/null || fail "지울 세션의 첫 턴"; done
python3 -I - "$PORCHR_SOCKET" "$TMP/state/trash" "${DS[@]}" <<'PY' || fail "세션 지우기를 뒤에서 (위 오류)"
import json, socket, sys, time
sock, trash, ids = sys.argv[1], sys.argv[2], sys.argv[3:]
gone, keep = ids[:3], ids[3]
s = socket.socket(socket.AF_UNIX); s.connect(sock); s.settimeout(1)
buf, nid, answers, removed, failed = b"", [0], {}, {}, []
def send(method, params):
    nid[0] += 1
    s.sendall((json.dumps({"jsonrpc": "2.0", "id": nid[0], "method": method, "params": params}) + "\n").encode())
    return nid[0]
def pump(until, secs):
    global buf
    end = time.time() + secs
    while not until() and time.time() < end:
        try:
            chunk = s.recv(65536)
        except socket.timeout:
            continue
        assert chunk, "코어가 연결을 끊었다"
        buf += chunk
        while b"\n" in buf:
            line, buf = buf.split(b"\n", 1)
            m = json.loads(line)
            if "id" in m:
                answers[m["id"]] = m
            elif m.get("method") == "sessions.removed":
                removed[m["params"]["sessionId"]] = (time.time(), m["params"])
            elif m.get("method") == "sessions.delete_failed":
                failed.append(m["params"])
    return until()
def call(method, params, secs=5):
    i = send(method, params)
    assert pump(lambda: i in answers, secs), f"{method}: {secs}초 안에 답이 없다"
    return answers.pop(i)
t0 = time.time()
reqs = [send("session.delete", {"sessionId": x}) for x in gone]
assert pump(lambda: all(r in answers for r in reqs), 1.5), f"session.delete는 받으면 바로 답한다 (1.5초 안에 셋 다): {sorted(answers)}"
took = time.time() - t0
planned = {}
for r, x in zip(reqs, gone):
    res = answers.pop(r).get("result")
    assert res and res["sessionId"] == x and res["trashPath"].startswith(trash + "/" + x), res
    planned[x] = res["trashPath"]
assert not any(x in removed for x in gone), "답은 다 지우기 전에 온다 (claude가 끝나는 데 3초)"
ls = {i["sessionId"]: i for i in call("session.list", {})["result"]}
assert all(ls[x].get("deleting") is True for x in gone), [ls[x] for x in gone]
assert "deleting" not in ls[keep], ("지우지 않는 세션에는 칸이 없다", ls[keep])
# 지우는 중인 세션은 받지 않는다 (porchr#11: 휴지통으로 가는 세션에 claude를 띄우지 않는다)
for method, params in [("session.prompt", {"sessionId": gone[0], "text": "지우는 중에 질문"}),
                       ("session.message.send", {"sessionId": gone[1], "text": "지우는 중에 보내기"}),
                       ("session.fork", {"sessionId": gone[2]}),
                       ("session.permission_mode.set", {"sessionId": gone[0], "mode": "plan"}),
                       ("session.adopt", {"agent": "claude", "agentSession": gone[1]}),
                       ("session.delete", {"sessionId": gone[2]})]:
    e = call(method, params).get("error")
    assert e and e["code"] == 1033, (method, e)
# 다 지우면 sessions.removed (옮긴 곳과 함께). claude 닫기를 같이 기다린다: 차례로면 3 × 3초가 넘는다
assert pump(lambda: all(x in removed for x in gone), 15), f"다 지우면 sessions.removed: {sorted(removed)} 실패 {failed}"
assert not failed, failed
last = max(removed[x][0] for x in gone) - t0
assert last < 7, f"claude 닫기를 같이 기다린다 (셋에 {last:.1f}초)"
for x in gone:
    assert removed[x][1].get("trashPath") == planned[x], (removed[x][1], planned[x])
ls = {i["sessionId"] for i in call("session.list", {})["result"]}
assert not ls & set(gone) and keep in ls, ls
print(f"      답 {took * 1000:.0f}ms, 셋 다 지움 {last:.1f}초")
PY
for s in "${DS[@]:0:3}"; do
  [ -d "$TMP/state/sessions/$s" ] && fail "지운 세션 폴더가 남았다: $s"
  [ -f "$TMP/state/trash/$s/deleted.json" ] || fail "휴지통에 deleted.json: $s"
done
LS="$("$BIN" ls)"; grep -q "${DS[3]}" <<<"$LS" || fail "지우지 않은 세션은 남는다: $LS"
pass "세션 지우기를 뒤에서: 바로 답, 목록에 deleting, 질문·보내기·이어받기·fork·모드·다시 지우기는 1033, claude 닫기를 같이 기다림, sessions.removed에 옮긴 곳"
T0="$(python3 -I -c 'import time; print(time.time())')"
"$BIN" rm "${DS[3]}" > "$TMP/rm-wait.txt" || fail "porchr rm: $(cat "$TMP/rm-wait.txt")"
TOOK="$(python3 -I -c 'import sys, time; print(time.time() - float(sys.argv[1]))' "$T0")"
grep -q "^지움: ${DS[3]} → .*/state/trash/${DS[3]}$" "$TMP/rm-wait.txt" || fail "rm이 옮긴 곳을 알린다: $(cat "$TMP/rm-wait.txt")"
[ -f "$TMP/state/trash/${DS[3]}/deleted.json" ] && [ ! -d "$TMP/state/sessions/${DS[3]}" ] || fail "rm이 끝나면 휴지통에 있다"
python3 -I -c 'import sys; sys.exit(0 if float(sys.argv[1]) >= 2.5 else 1)' "$TOOK" || fail "porchr rm은 claude가 끝나고 다 지울 때까지 기다린다 (${TOOK}초)"
pass "porchr rm은 다 지울 때까지 기다린다"
# 지우다 코어가 죽으면 (claude가 끝나기를 기다리는 동안) 다음에 뜰 때 마저 지운다
export PORCHR_FAKE_EXIT_DELAY=8
DK="$("$BIN" new --cwd "$SANDBOX")"
"$BIN" prompt "$DK" "코어가 죽는 동안 지울 세션" --wait > /dev/null
rpc session.delete "{\"sessionId\":\"$DK\"}" > /dev/null || fail "지우기 받음"
# 상태 폴더의 잠금 파일은 코어만 쥔다 (소켓에는 MCP 서버도 붙어 있다)
CORE_PID="$(lsof -t -- "$PORCHR_STATE_DIR/core.lock" 2>/dev/null | head -1)"
[ -n "$CORE_PID" ] || fail "코어 pid"
kill -9 "$CORE_PID"
for _ in $(seq 1 50); do kill -0 "$CORE_PID" 2>/dev/null || break; sleep 0.1; done
unset PORCHR_FAKE_EXIT_DELAY
[ -f "$TMP/state/sessions/$DK/session.json" ] || fail "claude가 끝나기 전에 죽었으니 세션 폴더는 아직 있다"
python3 -I -c 'import json,sys; sys.exit(0 if json.load(open(sys.argv[1])).get("deleting") is True else 1)' "$TMP/state/sessions/$DK/session.json" || fail "지우는 중 표시는 session.json에 남는다 (다음 코어가 마저 지운다)"
"$BIN" ls > /dev/null
for _ in $(seq 1 100); do [ -f "$TMP/state/trash/$DK/deleted.json" ] && break; sleep 0.1; done
[ -f "$TMP/state/trash/$DK/deleted.json" ] && [ ! -d "$TMP/state/sessions/$DK" ] || fail "다음에 뜬 코어가 마저 지운다"
grep -q "$DK" <<<"$("$BIN" ls)" && fail "마저 지운 세션은 목록에 없다"
"$BIN" stop > /dev/null
pass "지우다 코어가 죽으면 다음에 뜰 때 마저 지운다"

# 열린 파일 한도 (porchr#31): 코어는 뜰 때 열린 파일 soft 한도를 hard까지 올린다. soft 64로 띄운 코어도 claude가 떠 있는 세션 열셋을
# 다룬다 (세션마다 파이프 셋·기록 파일 둘·MCP 연결 하나를 쥔다: 올리지 않으면 열 개쯤에서 claude를 못 띄운다)
until_ok() { python3 -I -c 'import subprocess, sys; sys.exit(subprocess.run(sys.argv[2:], timeout=float(sys.argv[1]), stdout=subprocess.DEVNULL).returncode)' "$@"; }
FD1="$(ulimit -Sn 64; "$BIN" new --cwd "$SANDBOX")" || fail "soft 64로 코어 띄우기"
until_ok 20 "$BIN" prompt "$FD1" "열린 파일 1" --wait || fail "soft 64 코어의 첫 claude"
for i in $(seq 2 13); do
  FDS="$("$BIN" new --cwd "$SANDBOX")" || fail "세션 $i 만들기"
  until_ok 20 "$BIN" prompt "$FDS" "열린 파일 $i" --wait || fail "soft 64로 띄운 코어가 claude ${i}개째를 못 띄운다 (한도를 올리지 않았다): $(tail -3 "$TMP/state/logs/core.log")"
done
"$BIN" stop > /dev/null
pass "열린 파일 soft 한도 64로 띄운 코어도 claude 열셋을 띄운다 (hard까지 올린다)"

# 보낸 글 목록 (porchr#26, prompt_history.list): 사용자가 보낸 글만 (슬래시 명령·porchr send 포함. 다른 세션이 보낸 글·자동 이어 가기 글은
# 뺀다), 기준 세션의 글이 먼저·새 것부터·같은 글은 앞의 하나, 범위 session·folder(기준 세션과 같은 폴더)·all, 찾는 말, 개수, 턴이 도는
# 중에도 받은 글은 바로, 지운 세션의 글은 빠진다
"$BIN" stop > /dev/null
export PORCHR_SOCKET="$TMP/core-hist.sock" PORCHR_STATE_DIR="$TMP/state-hist"
mkdir -p "$SANDBOX/hist-a" "$SANDBOX/hist-b" "$SANDBOX/hist-d"
hist() { rpc prompt_history.list "$1"; }
texts() { python3 -I -c 'import json,sys; print(json.dumps([i["text"] for i in json.loads(sys.argv[1])["items"]], ensure_ascii=False))' "$1"; }
# ① 한도 뒤 이어 가기: 가짜 claude가 첫 턴을 한도로 끝내고, 코어가 Claude Code와 같은 글로 이어 간다 (그 글은 보낸 글이 아니다)
export PORCHR_FAKE_LIMIT='{"times": 1, "resets_in": 1}' PORCHR_TEST_AUTO_CONTINUE_DELAY_MS=300
HD="$("$BIN" new --cwd "$SANDBOX/hist-d")"
"$BIN" prompt "$HD" "한도 전 글" --wait > /dev/null
wait_for '[ "$(turns_of "$HD")" = 2 ]' || fail "보낸 글: 한도가 풀리면 porchr가 이어 간다"
wait_state "$HD" idle || fail "보낸 글: 이어 간 턴이 끝난다"
"$BIN" stop > /dev/null
unset PORCHR_FAKE_LIMIT PORCHR_TEST_AUTO_CONTINUE_DELAY_MS
# ② 세 세션: HA·HB는 같은 폴더, HC는 다른 폴더
HA="$("$BIN" new --cwd "$SANDBOX/hist-a")"
HB="$("$BIN" new --cwd "$SANDBOX/hist-a")"
HC="$("$BIN" new --cwd "$SANDBOX/hist-b")"
"$BIN" prompt "$HA" "첫째 글" --wait > /dev/null
"$BIN" prompt "$HB" "옆 세션 글" --wait > /dev/null
"$BIN" prompt "$HA" "/effort low" --wait > /dev/null
"$BIN" prompt "$HC" "다른 폴더 글" --wait > /dev/null
"$BIN" prompt "$HA" $'둘째\n여러 줄 글' --wait > /dev/null
"$BIN" prompt "$HB" "첫째 글" --wait > /dev/null
"$BIN" send "$HA" "CLI로 보낸 사용자 글" > /dev/null || fail "보낸 글: porchr send"
wait_for '[ "$(turns_of "$HA")" = 4 ]' && wait_state "$HA" idle || fail "보낸 글: porchr send로 연 턴"
"$BIN" send "$HA" "다른 세션이 보낸 글" --from "$HC" > /dev/null || fail "보낸 글: porchr send --from"
wait_for '[ "$(turns_of "$HA")" = 5 ]' && wait_state "$HA" idle || fail "보낸 글: 다른 세션의 글로 연 턴"
R="$(hist "{\"sessionId\":\"$HA\"}")" || fail "prompt_history.list: $R"
[ "$(texts "$R")" = '["CLI로 보낸 사용자 글", "둘째\n여러 줄 글", "/effort low", "첫째 글", "옆 세션 글"]' ] || fail "기본 범위는 같은 폴더: 이 세션 글이 먼저 새 것부터, 같은 글은 하나, 다른 세션이 보낸 글은 빼고: $(texts "$R")"
python3 -I - "$R" "$HA" "$SANDBOX/hist-a" <<'PY' || fail "보낸 글 한 줄의 칸: $R"
import json, os, sys
r, sid, cwd = json.loads(sys.argv[1]), sys.argv[2], sys.argv[3]
i = r["items"][0]
# 세션의 폴더는 코어가 실제 경로로 둔다 ($TMPDIR의 /var → /private/var)
assert i["sessionId"] == sid and i["cwd"] == os.path.realpath(cwd) and i["seq"] > 0 and i["ts"] > 1_700_000_000_000, i
assert r["items"][-1]["sessionId"] != sid, r
assert not r.get("more") and not r.get("indexing"), r
PY
R="$(hist "{\"sessionId\":\"$HA\",\"scope\":\"session\"}")" || fail "범위 session"
[ "$(texts "$R")" = '["CLI로 보낸 사용자 글", "둘째\n여러 줄 글", "/effort low", "첫째 글"]' ] || fail "범위 session은 이 세션 글만: $(texts "$R")"
R="$(hist "{\"sessionId\":\"$HA\",\"scope\":\"all\"}")" || fail "범위 all"
[ "$(texts "$R")" = '["CLI로 보낸 사용자 글", "둘째\n여러 줄 글", "/effort low", "첫째 글", "다른 폴더 글", "옆 세션 글", "한도 전 글"]' ] || fail "범위 all: 이 세션 글 다음 다른 세션 글이 새 것부터, 한도 뒤 이어 간 글은 빼고: $(texts "$R")"
R="$(hist "{\"sessionId\":\"$HB\",\"scope\":\"folder\"}")" || fail "HB 기준"
[ "$(texts "$R")" = '["첫째 글", "옆 세션 글", "CLI로 보낸 사용자 글", "둘째\n여러 줄 글", "/effort low"]' ] || fail "기준 세션이 바뀌면 그 세션 글이 먼저: $(texts "$R")"
R="$(hist "{\"sessionId\":\"$HA\",\"scope\":\"all\",\"query\":\"글 첫째\"}")" || fail "찾는 말"
[ "$(texts "$R")" = '["첫째 글"]' ] || fail "찾는 말은 띄어 쓴 말이 모두 든 글: $(texts "$R")"
R="$(hist "{\"sessionId\":\"$HA\",\"scope\":\"all\",\"query\":\"EFFORT\"}")" || fail "찾는 말 대소문자"
[ "$(texts "$R")" = '["/effort low"]' ] || fail "찾는 말은 대소문자를 가리지 않는다: $(texts "$R")"
R="$(hist "{\"sessionId\":\"$HA\",\"limit\":2}")" || fail "개수"
[ "$(texts "$R")" = '["CLI로 보낸 사용자 글", "둘째\n여러 줄 글"]' ] && grep -q '"more": true' <<<"$R" || fail "개수를 넘으면 more: $R"
hist "{\"sessionId\":\"$HA\",\"scope\":\"everywhere\"}" > /dev/null && fail "모르는 범위는 오류"
hist "{\"sessionId\":\"없는세션\"}" > /dev/null && fail "없는 세션은 오류"
pass "보낸 글 목록: 사용자가 보낸 글만, 이 세션 먼저·새 것부터·같은 글 하나, 범위 session·folder·all, 찾는 말, 개수"
# ③ 턴이 도는 중에도 코어가 받은 글은 바로 든다 (색인은 턴이 끝나야 따라잡는다)
"$BIN" stop > /dev/null
export PORCHR_FAKE_DELAY=0.3
"$BIN" prompt "$HA" "도는 중 보낸 글" > /dev/null || fail "보낸 글: 턴 시작"
wait_state "$HA" running || fail "보낸 글: 턴이 돈다"
R="$(hist "{\"sessionId\":\"$HA\",\"scope\":\"session\"}")" || fail "도는 중 목록"
wait_state "$HA" running || fail "보낸 글: 목록을 받은 뒤에도 턴이 돌고 있어야 시험이 뜻이 있다"
[ "$(texts "$R")" = '["도는 중 보낸 글", "CLI로 보낸 사용자 글", "둘째\n여러 줄 글", "/effort low", "첫째 글"]' ] || fail "턴이 도는 중에도 받은 글은 맨 앞: $(texts "$R")"
"$BIN" cancel "$HA" > /dev/null 2>&1 || true
for _ in $(seq 1 100); do grep "$HA" <<<"$("$BIN" ls)" | grep -q " idle " && break; sleep 0.1; done
unset PORCHR_FAKE_DELAY
"$BIN" stop > /dev/null
# ④ 지운 세션의 글은 빠진다 (porchr rm은 코어를 띄우지 않는다: 새 코어는 ls로)
"$BIN" ls > /dev/null
"$BIN" rm "$HB" > /dev/null || fail "보낸 글: HB 지우기"
R="$(hist "{\"sessionId\":\"$HA\"}")" || fail "지운 뒤 목록"
[ "$(texts "$R")" = '["도는 중 보낸 글", "CLI로 보낸 사용자 글", "둘째\n여러 줄 글", "/effort low", "첫째 글"]' ] || fail "지운 세션의 글은 빠진다: $(texts "$R")"
"$BIN" stop > /dev/null
export PORCHR_SOCKET="$TMP/core.sock" PORCHR_STATE_DIR="$TMP/state"
pass "보낸 글 목록: 턴이 도는 중에도 받은 글은 바로, 지운 세션의 글은 빠진다"

# 멈춘 턴의 글을 입력창으로 (porchr#27): 사용자가 멈추며 allowRewind(입력창이 비었다)를 실었고, session.prompt로 연 턴이고, 그 글 뒤 에이전트
# 글·도구 호출이 없고(생각만은 없는 것으로 본다), 쌓인 글이 없으면 코어가 claude의 대화를 그 글 앞으로 되감고(제어 요청 rewind_conversation,
# 대상은 그 글의 되돌림 uuid) 그 턴의 turn_ended 뒤에 turn_rewound(promptSeq·text)를 낸다. 이벤트·원본·보낸 글 목록에는 그대로 남는다.
# 아니면 지금처럼 둔다: 글이 나온 뒤, allowRewind 없이(CLI), 받은 글로 연 턴, 쌓인 글이 있을 때, 되감기를 모르는 CLI, 되감지 못했다는 답
"$BIN" stop > /dev/null
STATE_BEFORE_RW="$PORCHR_STATE_DIR"
export PORCHR_SOCKET="$TMP/core-rw.sock" PORCHR_STATE_DIR="$TMP/state-rw"
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/rewind.jsonl" PORCHR_FAKE_DELAY=0.03
export PORCHR_FAKE_CONTROL_LOG="$TMP/control-rw.log" PORCHR_FAKE_OUT_LOG="$TMP/fake-out-rw.log"
mkdir -p "$SANDBOX/rw" "$SANDBOX/rw-from"
RW="$("$BIN" new --cwd "$SANDBOX/rw")"
RWF="$("$BIN" new --cwd "$SANDBOX/rw-from")"
ev_count() { "$BIN" events "$1" | grep -c "\"kind\":\"$2\"" || true; }
# 그 종류의 이벤트가 n개보다 많아질 때까지 (최대 10초)
wait_more() { for _ in $(seq 200); do [ "$(ev_count "$1" "$2")" -gt "$3" ] && return 0; sleep 0.05; done; return 1; }
rewinds_asked() { grep -c '"subtype": "rewind_conversation"' "$TMP/control-rw.log" 2>/dev/null || true; }
cancel_rw() { rpc session.cancel "{\"sessionId\":\"$1\",\"allowRewind\":true}" > /dev/null; }
# 생각이 나오는 동안(글은 아직) 멈춘다: 이 세션의 생각 조각이 하나 더 나오면 멈추기
stop_in_thought() {
  local t0 m0; t0="$(ev_count "$1" agent_thought_chunk)"; m0="$(ev_count "$1" agent_message_chunk)"
  wait_more "$1" agent_thought_chunk "$t0" || fail "되감기 $3: 생각이 나온다"
  [ "$(ev_count "$1" agent_message_chunk)" = "$m0" ] || fail "되감기 $3: 아직 글이 없어야 시험이 뜻이 있다"
  $2 "$1" > /dev/null || fail "되감기 $3: 멈추기"
  wait_state "$1" idle || fail "되감기 $3: 멈춘 뒤 쉼"
}
# ① 생각만 나온 뒤 멈춤 → 되감는다
"$BIN" prompt "$RW" "기억할 낱말은 파인애플" > /dev/null || fail "되감기 ①: 질문"
stop_in_thought "$RW" cancel_rw ①
[ "$(ev_count "$RW" turn_rewound)" = 1 ] || fail "되감기 ①: 생각만 나온 턴을 allowRewind로 멈추면 turn_rewound: $("$BIN" events "$RW" | tail -5)"
"$BIN" events "$RW" > "$TMP/rw-ev1.jsonl"
python3 -I - "$TMP/rw-ev1.jsonl" "$TMP/fake-out-rw.log" "$TMP/control-rw.log" <<'PY' || fail "되감기 ①: 이벤트·되감은 대상"
import json, sys
evs = [json.loads(l) for l in open(sys.argv[1])]
users = [e for e in evs if e["kind"] == "user_message_chunk" and e["payload"]["content"].get("text") == "기억할 낱말은 파인애플"]
assert len(users) == 1, "사용자 글은 이벤트에 남는다"
rw = [e for e in evs if e["kind"] == "turn_rewound"]
assert len(rw) == 1 and rw[0]["payload"]["text"] == "기억할 낱말은 파인애플", rw
assert rw[0]["payload"]["promptSeq"] == users[0]["seq"], ("promptSeq는 그 글의 user_message_chunk", rw, users[0]["seq"])
ends = [e for e in evs if e["kind"] == "turn_ended" and e["seq"] > users[0]["seq"]]
assert ends and ends[0]["payload"]["stopReason"] == "cancelled" and ends[0]["seq"] < rw[0]["seq"], ("turn_rewound는 그 턴의 turn_ended 뒤", ends, rw)
assert not [e for e in evs if e["kind"] == "user_message_chunk" and e["seq"] > users[0]["seq"]], "되감은 뒤 다음 글은 아직 없다"
# 되감은 대상은 그 글의 되돌림(--replay-user-messages) uuid
replays = [m for m in map(json.loads, open(sys.argv[2])) if m.get("type") == "user" and m.get("isReplay")
           and json.dumps(m.get("message"), ensure_ascii=False).find("기억할 낱말은 파인애플") >= 0]
asks = [r for r in map(json.loads, open(sys.argv[3])) if r["subtype"] == "rewind_conversation"]
assert len(replays) == 1 and len(asks) == 1, (replays, asks)
assert asks[0]["request"]["target_message_uuid"] == replays[0]["uuid"], (asks, replays)
PY
grep -q 'rewind_conversation' "$TMP/state-rw/sessions/$RW/raw.jsonl" || fail "되감기 ①: 보낸 제어 요청은 원본에 남는다"
R="$(rpc prompt_history.list "{\"sessionId\":\"$RW\",\"scope\":\"session\"}")" || fail "되감기 ①: 보낸 글 목록"
grep -q "기억할 낱말은 파인애플" <<<"$R" || fail "되감기 ①: 되돌린 글은 보냈던 글이라 보낸 글 목록에 남는다: $R"
"$BIN" prompt "$RW" "다음 질문" --wait > "$TMP/rw2.txt" || fail "되감기 ①: 되감은 뒤 다음 턴"
grep -q "답 2의 줄 30" "$TMP/rw2.txt" || fail "되감기 ①: 되감은 뒤 다음 턴이 끝까지: $(tail -3 "$TMP/rw2.txt")"
pass "멈춘 턴 되감기: 생각만 나온 턴을 allowRewind로 멈추면 그 글의 되돌림 uuid로 되감고 turn_ended 뒤 turn_rewound, 기록·원본·보낸 글 목록에는 남는다"
# ② 글이 나온 뒤 멈춤 → 그대로 (코어는 되감기를 묻지도 않는다)
M0="$(ev_count "$RW" agent_message_chunk)"
"$BIN" prompt "$RW" "글이 나온 뒤 멈춤" > /dev/null || fail "되감기 ②: 질문"
wait_more "$RW" agent_message_chunk "$M0" || fail "되감기 ②: 글이 나온다"
cancel_rw "$RW" || fail "되감기 ②: 멈추기"
wait_state "$RW" idle || fail "되감기 ②: 쉼"
[ "$(ev_count "$RW" turn_rewound)" = 1 ] && [ "$(rewinds_asked)" = 1 ] || fail "되감기 ②: 글이 나온 뒤 멈추면 되감지 않는다"
# ③ allowRewind 없이 (porchr cancel) → 그대로
"$BIN" prompt "$RW" "allowRewind 없이" > /dev/null || fail "되감기 ③: 질문"
stop_in_thought "$RW" "$BIN cancel" ③
[ "$(ev_count "$RW" turn_rewound)" = 1 ] && [ "$(rewinds_asked)" = 1 ] || fail "되감기 ③: allowRewind 없이 멈추면 되감지 않는다"
# ④ 다른 세션이 보낸 글로 연 턴 → 그대로
"$BIN" send "$RW" "받은 글로 연 턴" --from "$RWF" > /dev/null || fail "되감기 ④: 보내기"
stop_in_thought "$RW" cancel_rw ④
[ "$(ev_count "$RW" turn_rewound)" = 1 ] && [ "$(rewinds_asked)" = 1 ] || fail "되감기 ④: 받은 글로 연 턴은 되감지 않는다"
# ⑤ 쌓인 글이 있을 때 → 그대로, 쌓인 글로 다음 턴
"$BIN" prompt "$RW" "쌓인 글이 있을 때" > /dev/null || fail "되감기 ⑤: 질문"
T0="$(ev_count "$RW" agent_thought_chunk)"
wait_more "$RW" agent_thought_chunk "$T0" || fail "되감기 ⑤: 생각이 나온다"
"$BIN" send "$RW" "쌓인 글" --from "$RWF" > /dev/null || fail "되감기 ⑤: 턴 중에 보내기"
E0="$(ev_count "$RW" turn_ended)"
cancel_rw "$RW" || fail "되감기 ⑤: 멈추기"
wait_more "$RW" turn_ended "$((E0 + 1))" || fail "되감기 ⑤: 쌓인 글로 다음 턴이 끝난다"
wait_state "$RW" idle || fail "되감기 ⑤: 쉼"
[ "$(ev_count "$RW" turn_rewound)" = 1 ] && [ "$(rewinds_asked)" = 1 ] || fail "되감기 ⑤: 쌓인 글이 있으면 되감지 않는다"
pass "멈춘 턴 되감기: 글이 나온 뒤·allowRewind 없이·받은 글로 연 턴·쌓인 글이 있을 때는 되감지 않는다"
# ⑥ 되감기를 모르는 CLI (오류 답) → 그대로, 다음 턴은 돈다. 코어를 다시 띄워도 앞의 turn_rewound는 기록에 있다
"$BIN" stop > /dev/null
export PORCHR_FAKE_OLD_CLI=1
"$BIN" prompt "$RW" "되감기를 모르는 CLI" > /dev/null || fail "되감기 ⑥: 질문"
stop_in_thought "$RW" cancel_rw ⑥
[ "$(rewinds_asked)" = 2 ] || fail "되감기 ⑥: 조건이 맞으면 되감기를 묻는다 ($(rewinds_asked))"
[ "$(ev_count "$RW" turn_rewound)" = 1 ] || fail "되감기 ⑥: CLI가 오류로 답하면 되감지 않는다"
"$BIN" prompt "$RW" "그다음 질문" --wait > "$TMP/rw6.txt" || fail "되감기 ⑥: 다음 턴"
grep -q "답 2의 줄 30" "$TMP/rw6.txt" || fail "되감기 ⑥: 되감지 못한 뒤 다음 턴: $(tail -3 "$TMP/rw6.txt")"
unset PORCHR_FAKE_OLD_CLI
# ⑦ 되감지 못했다는 답 (rewound: false, 진짜의 target_not_found 모양) → 그대로
"$BIN" stop > /dev/null
export PORCHR_FAKE_REWIND_FAIL=1
"$BIN" prompt "$RW" "되감지 못했다는 답" > /dev/null || fail "되감기 ⑦: 질문"
stop_in_thought "$RW" cancel_rw ⑦
[ "$(rewinds_asked)" = 3 ] && [ "$(ev_count "$RW" turn_rewound)" = 1 ] || fail "되감기 ⑦: rewound false면 되감지 않는다 ($(rewinds_asked))"
"$BIN" prompt "$RW" "그다음 질문 둘" --wait > /dev/null || fail "되감기 ⑦: 다음 턴"
unset PORCHR_FAKE_REWIND_FAIL
pass "멈춘 턴 되감기: CLI가 오류로 답하거나 되감지 못했다고 답하면 그대로, 다음 턴은 돈다, 앞의 turn_rewound는 다시 띄운 코어의 기록에도"
"$BIN" stop > /dev/null
unset PORCHR_FAKE_DELAY PORCHR_FAKE_CONTROL_LOG PORCHR_FAKE_OUT_LOG
export PORCHR_SOCKET="$TMP/core.sock" PORCHR_STATE_DIR="$STATE_BEFORE_RW"

# 세션별 토큰 (porchr#28): 코어가 턴 끝마다 에이전트가 알린 그 턴의 몫(Claude `result.model_usage_since_last_result`: 앞 result 뒤 늘어난 몫,
# 모델마다 입력·출력·캐시 읽기·캐시 쓰기·정가 어림 비용, 서브에이전트 몫 포함)을 그 턴의 turn_ended `tokens`에 싣고 세션마다 더해 session.json에
# 두고 SessionInfo `tokens`로 준다. 코어를 다시 띄워도 같다. 그 칸이 없는 session.json(옛 코어가 쓴 것)은 코어가 뜰 때 원본(raw)에서 한 번
# 채운다. 그 칸을 주지 않는 옛 Claude Code는 `result.usage`(본 고리의 몫만)를 그 턴의 모델에 더하고 비용 없이 `mainLoopOnly`
"$BIN" stop > /dev/null
STATE_BEFORE_TK="$PORCHR_STATE_DIR"
export PORCHR_SOCKET="$TMP/core-tk.sock" PORCHR_STATE_DIR="$TMP/state-tk"
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl"
mkdir -p "$SANDBOX/tk" "$SANDBOX/tk-old"
TK="$("$BIN" new --cwd "$SANDBOX/tk")"
"$BIN" prompt "$TK" "첫 턴" --wait > /dev/null || fail "토큰: 첫 턴"
"$BIN" prompt "$TK" "둘째 턴" --wait > /dev/null || fail "토큰: 둘째 턴"
# 녹화의 두 result에서 기대값: since = 두 model_usage_since_last_result의 모델마다 합, main = 두 usage의 합(본 고리, 녹화의 모델)
tk_check() {  # tk_check <세션> <since|main> <무엇>: session.list의 tokens가 녹화의 두 턴 합인가
  python3 -I - "$(rpc session.list '{}')" "$1" "$2" "$ROOT/fixtures/claude/multiturn.jsonl" <<'PY' || fail "토큰 $3 (위 오류)"
import json, sys
lst, sid, how, fx = json.loads(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4]
results = [m["msg"] for m in map(json.loads, open(fx)) if m.get("dir") == "out" and m["msg"].get("type") == "result"]
assert len(results) == 2, results
want = {}
for r in results:
    if how == "since":
        for model, u in r["model_usage_since_last_result"].items():
            w = want.setdefault(model, {"inputTokens": 0, "outputTokens": 0, "cacheReadTokens": 0, "cacheWriteTokens": 0, "costUsd": 0.0})
            w["inputTokens"] += u["inputTokens"]; w["outputTokens"] += u["outputTokens"]
            w["cacheReadTokens"] += u["cacheReadInputTokens"]; w["cacheWriteTokens"] += u["cacheCreationInputTokens"]; w["costUsd"] += u["costUSD"]
    else:
        u = r["usage"]
        w = want.setdefault("claude-opus-5-5", {"inputTokens": 0, "outputTokens": 0, "cacheReadTokens": 0, "cacheWriteTokens": 0})
        w["inputTokens"] += u["input_tokens"]; w["outputTokens"] += u["output_tokens"]
        w["cacheReadTokens"] += u["cache_read_input_tokens"]; w["cacheWriteTokens"] += u["cache_creation_input_tokens"]
s = next(i for i in lst if i["sessionId"] == sid)
t = s.get("tokens")
assert t, ("SessionInfo에 tokens", s)
assert t["turns"] == 2, t
assert t.get("mainLoopOnly", False) == (how == "main"), ("mainLoopOnly는 본 고리의 몫만 센 턴이 있을 때만", t)
got = {m["model"]: m for m in t["models"]}
assert set(got) == set(want), (got, want)
for model, w in want.items():
    g = got[model]
    for k in ("inputTokens", "outputTokens", "cacheReadTokens", "cacheWriteTokens"):
        assert g[k] == w[k], (model, k, g, w)
    if "costUsd" in w:
        assert abs(g["costUsd"] - w["costUsd"]) < 1e-9, (model, g, w)
    else:
        assert "costUsd" not in g, ("본 고리의 몫만 아는 턴은 비용을 모른다", g)
PY
}
tk_check "$TK" since "두 턴 합 = 두 model_usage_since_last_result의 합"
# 그 턴의 몫은 turn_ended에도 (녹화의 그 턴 그대로)
"$BIN" events "$TK" > "$TMP/tk-ev.jsonl"
python3 -I - "$TMP/tk-ev.jsonl" "$ROOT/fixtures/claude/multiturn.jsonl" <<'PY' || fail "토큰: turn_ended의 그 턴의 몫"
import json, sys
ends = [e["payload"] for e in map(json.loads, open(sys.argv[1])) if e["kind"] == "turn_ended"]
results = [m["msg"] for m in map(json.loads, open(sys.argv[2])) if m.get("dir") == "out" and m["msg"].get("type") == "result"]
assert len(ends) == 2, ends
for e, r in zip(ends, results):
    t = e.get("tokens")
    assert t and not t.get("mainLoopOnly"), e
    got = {m["model"]: m for m in t["models"]}
    for model, u in r["model_usage_since_last_result"].items():
        g = got[model]
        assert (g["inputTokens"], g["outputTokens"], g["cacheReadTokens"], g["cacheWriteTokens"]) == \
            (u["inputTokens"], u["outputTokens"], u["cacheReadInputTokens"], u["cacheCreationInputTokens"]), (g, u)
        assert abs(g["costUsd"] - u["costUSD"]) < 1e-9, (g, u)
PY
python3 -I -c 'import json,sys; t=json.load(open(sys.argv[1])).get("tokens"); assert t and t["turns"] == 2, t' "$TMP/state-tk/sessions/$TK/session.json" \
  || fail "토큰: 합은 session.json에"
pass "세션별 토큰: 두 턴 합 = 두 model_usage_since_last_result의 합 (모델마다 토큰·비용), 턴마다 turn_ended에, session.json에"
# 코어를 다시 띄워도 같다
"$BIN" stop > /dev/null
"$BIN" ls > /dev/null
tk_check "$TK" since "코어를 다시 띄운 뒤"
# 옛 코어가 쓴 session.json (tokens 칸을 모른다): 코어가 뜰 때 원본에서 한 번 채운다. 다음에 다시 띄워도 두 번 세지 않는다
"$BIN" stop > /dev/null
python3 -I - "$TMP/state-tk/sessions/$TK/session.json" <<'PY' || fail "토큰: session.json 고치기"
import json, sys
p = sys.argv[1]; m = json.load(open(p))
for k in [k for k in m if k.lower().startswith("tokens")]:
    del m[k]
open(p, "w").write(json.dumps(m, ensure_ascii=False, separators=(",", ":")))
PY
"$BIN" ls > /dev/null
tk_check "$TK" since "옛 session.json은 원본에서 채운다"
"$BIN" stop > /dev/null
"$BIN" ls > /dev/null
tk_check "$TK" since "채운 뒤 다시 띄워도 두 번 세지 않는다"
pass "세션별 토큰: 코어를 다시 띄워도 같다, tokens 칸이 없는 옛 session.json은 원본에서 한 번 채운다"
# 그 턴의 몫을 주지 않는 옛 Claude Code: result.usage(본 고리)를 그 턴의 모델에, 비용 없이, mainLoopOnly
"$BIN" stop > /dev/null
export PORCHR_FAKE_NO_TURN_USAGE=1
TKO="$("$BIN" new --cwd "$SANDBOX/tk-old")"
"$BIN" prompt "$TKO" "첫 턴" --wait > /dev/null || fail "토큰 옛 판: 첫 턴"
"$BIN" prompt "$TKO" "둘째 턴" --wait > /dev/null || fail "토큰 옛 판: 둘째 턴"
tk_check "$TKO" main "옛 판은 usage를 그 턴의 모델에 (mainLoopOnly)"
"$BIN" stop > /dev/null
"$BIN" ls > /dev/null
tk_check "$TKO" main "옛 판도 코어를 다시 띄운 뒤"
unset PORCHR_FAKE_NO_TURN_USAGE
pass "세션별 토큰: 그 턴의 몫을 주지 않는 옛 CLI는 본 고리의 usage를 그 턴의 모델에 더하고 서브에이전트 빠짐(mainLoopOnly), 비용 없음"
"$BIN" stop > /dev/null
export PORCHR_SOCKET="$TMP/core.sock" PORCHR_STATE_DIR="$STATE_BEFORE_TK"

# 질문에 붙인 그림 (porchr#30): session.prompt의 images. 코어는 그림마다 받은 바이트 그대로 세션 폴더 images/<n>.<확장자>에 두고 (n은 세션마다
# 1부터, 질문과 코어 다시 띄우기를 넘어 이어진다), 기록에는 글 user_message_chunk 뒤에 그림마다 resource_link(file:// 주소, 이름, mimeType)를
# 남긴다 (그림 바이트는 이벤트에 넣지 않는다. 이름이 없으면 그 질문 안 차례로 Image #k). claude에는 stream-json 사용자 글을 [글, base64 image
# 블록 …] 배열로 보내고, 원본 in 줄은 보낸 줄 그대로(base64까지). 그 되돌림(같은 배열)은 agent_output으로 새지 않는다. 받을 수 없는 그림
# (base64가 아니다·목록 밖 형식·바이트 머리가 mimeType과 다르다·한도 넘음)이 하나라도 있으면 질문 전체를 INVALID_PARAMS로 받지 않는다 (턴도 파일도 없다)
"$BIN" stop > /dev/null
STATE_BEFORE_IMG="$PORCHR_STATE_DIR"
export PORCHR_SOCKET="$TMP/core-img.sock" PORCHR_STATE_DIR="$TMP/state-img"
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl" PORCHR_FAKE_PROMPT_LOG="$TMP/prompts-img.log" PORCHR_FAKE_OUT_LOG="$TMP/fake-out-img.log"
mkdir -p "$SANDBOX/img" "$TMP/img"
# 16×16 빨강 PNG, 머리만 맞는 JPEG·GIF·WebP, 그림이 아닌 글 파일
python3 -I - "$TMP/img" <<'PY' || fail "그림: 시험 파일 만들기"
import os, struct, sys, zlib
d = sys.argv[1]
def chunk(t, b):
    return struct.pack(">I", len(b)) + t + b + struct.pack(">I", zlib.crc32(t + b) & 0xffffffff)
raw = b"".join(b"\x00" + b"\xff\x00\x00" * 16 for _ in range(16))
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 16, 16, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")
files = {"red.png": png, "a.jpg": b"\xff\xd8\xff\xe0\x00\x10JFIF\x00" + bytes(range(40)), "b.gif": b"GIF89a\x01\x00\x01\x00" + bytes(20),
         "c.webp": b"RIFF\x1a\x00\x00\x00WEBPVP8L" + bytes(14), "note.txt": "그림이 아닌 글\n".encode()}
for name, b in files.items():
    open(os.path.join(d, name), "wb").write(b)
PY
IM="$("$BIN" new --cwd "$SANDBOX/img")"
# ① porchr prompt --image: 형식은 파일 머리로, 이름은 Image #1, 글은 쓴 그대로
"$BIN" prompt "$IM" "[Image #1] 무슨 색?" --image "$TMP/img/red.png" --wait > "$TMP/img1.txt" || fail "그림 ①: porchr prompt --image: $(cat "$TMP/img1.txt")"
[ "$(grep -c 'Image #1.*image/png.*images/1\.png' "$TMP/img1.txt" || true)" = 1 ] || fail "그림 ①: 글 출력에 그림 조각 한 줄: $(cat "$TMP/img1.txt")"
# ② 받을 수 없는 그림 → 질문 전체를 받지 않는다 (턴·파일·보낸 줄 없음). 한도를 넘는 그림은 PNG 머리 + 0으로 한도 + 1바이트
python3 -I - "$PORCHR_SOCKET" "$IM" "$TMP/img" <<'PY' || fail "그림 ②: 받을 수 없는 그림 (위 오류)"
import base64, json, os, socket, sys
sock, sid, d = sys.argv[1:4]
b64 = lambda b: base64.b64encode(b).decode()
png = open(os.path.join(d, "red.png"), "rb").read()
big = b"\x89PNG\r\n\x1a\n" + bytes(32 * 1024 * 1024 + 1 - 8)
cases = {
    "base64가 아니다": [{"data": "%%%%", "mimeType": "image/png"}],
    "목록 밖 형식": [{"data": b64(b"BM" + bytes(30)), "mimeType": "image/bmp"}],
    "머리가 mimeType과 다르다": [{"data": b64(png), "mimeType": "image/jpeg"}],
    "한도 넘음": [{"data": b64(big), "mimeType": "image/png"}],
    "하나라도 받을 수 없으면 전체를": [{"data": b64(png), "mimeType": "image/png"}, {"data": "%%%%", "mimeType": "image/png"}],
}
s = socket.socket(socket.AF_UNIX); s.connect(sock); s.settimeout(30)
f = s.makefile("rb")
for i, (what, images) in enumerate(cases.items(), 1):
    s.sendall((json.dumps({"jsonrpc": "2.0", "id": i, "method": "session.prompt", "params": {"sessionId": sid, "text": what, "images": images}}) + "\n").encode())
    while True:
        m = json.loads(f.readline())
        if m.get("id") == i:
            break
    assert "error" in m and m["error"]["code"] == -32602 and m["error"]["message"], (what, m)
    print("  거절:", what, "→", m["error"]["message"])
PY
[ "$(ls "$TMP/state-img/sessions/$IM/images")" = "1.png" ] || fail "그림 ②: 받지 않은 질문의 그림 파일은 남지 않는다: $(ls "$TMP/state-img/sessions/$IM/images")"
[ "$("$BIN" events "$IM" | grep -c '"kind":"user_message_chunk"' || true)" = 2 ] || fail "그림 ②: 받지 않은 질문은 이벤트가 없다"
[ "$(grep '"dir":"in"' "$TMP/state-img/sessions/$IM/raw.jsonl" | grep -c '"type":"user"' || true)" = 1 ] || fail "그림 ②: 받지 않은 질문은 claude에 가지 않는다"
wait_state "$IM" idle || fail "그림 ②: 받지 않은 질문은 턴을 열지 않는다"
pass "질문에 붙인 그림: 받을 수 없는 그림(base64 아님·목록 밖 형식·머리가 다름·한도 넘음)이 하나라도 있으면 INVALID_PARAMS, 턴·파일·보낸 줄 없음"
# ③ 코어를 다시 띄운 뒤 RPC로 그림 셋: 번호는 폴더에서 이어진다 (2.jpg·3.gif·4.webp), 이름이 없으면 그 질문 안 차례로. 이번 claude는 진짜가
# 큰 그림을 줄여 되돌리듯 그림을 다른 형식·데이터로 되돌린다: 글과 그림 수가 같으니 자기 되돌림이다 (새지 않는다, 원본 out 줄에는 그대로)
"$BIN" stop > /dev/null
export PORCHR_FAKE_REPLAY_REENCODE=1
"$BIN" ls > /dev/null
PARAMS="$(python3 -I - "$IM" "$TMP/img" <<'PY'
import base64, json, os, sys
sid, d = sys.argv[1:3]
b64 = lambda n: base64.b64encode(open(os.path.join(d, n), "rb").read()).decode()
print(json.dumps({"sessionId": sid, "text": "그림 셋", "images": [
    {"data": b64("a.jpg"), "mimeType": "image/jpeg"}, {"data": b64("b.gif"), "mimeType": "image/gif", "name": "다른 그림"},
    {"data": b64("c.webp"), "mimeType": "image/webp"}]}))
PY
)" || fail "그림 ③: 인자 만들기"
rpc session.prompt "$PARAMS" > /dev/null || fail "그림 ③: session.prompt images"
for _ in $(seq 200); do [ "$("$BIN" events "$IM" | grep -c '"kind":"turn_ended"' || true)" = 2 ] && break; sleep 0.05; done
wait_state "$IM" idle || fail "그림 ③: 턴 끝"
# ④ 그림이 아닌 파일은 CLI가 보내지 않는다
"$BIN" prompt "$IM" "글 파일" --image "$TMP/img/note.txt" > "$TMP/img4.txt" 2>&1 && fail "그림 ④: 그림이 아닌 파일은 오류: $(cat "$TMP/img4.txt")"
"$BIN" events "$IM" > "$TMP/img-ev.jsonl"
python3 -I - "$TMP/img-ev.jsonl" "$TMP/state-img/sessions/$IM" "$TMP/img" "$TMP/prompts-img.log" "$TMP/fake-out-img.log" <<'PY' || fail "그림: 기록·파일·원본·claude가 받은 것 (위 오류)"
import base64, hashlib, json, os, sys, urllib.parse
evs = [json.loads(l) for l in open(sys.argv[1])]
sdir, d = sys.argv[2], sys.argv[3]
prompts = [json.loads(l) for l in open(sys.argv[4])]
fake_out = [json.loads(l) for l in open(sys.argv[5])]
src = {n: open(os.path.join(d, n), "rb").read() for n in ("red.png", "a.jpg", "b.gif", "c.webp")}
b64 = {n: base64.b64encode(b).decode() for n, b in src.items()}
want = [("[Image #1] 무슨 색?", [("red.png", "image/png", "Image #1", "1.png")]),
        ("그림 셋", [("a.jpg", "image/jpeg", "Image #1", "2.jpg"), ("b.gif", "image/gif", "다른 그림", "3.gif"), ("c.webp", "image/webp", "Image #3", "4.webp")])]
# 기록: 글 조각 뒤에 그림마다 resource_link 조각 (바이트는 넣지 않는다)
users = [e["payload"]["content"] for e in evs if e["kind"] == "user_message_chunk"]
expect = []
for text, imgs in want:
    expect.append({"type": "text", "text": text})
    for _, mime, name, _ in imgs:
        expect.append({"type": "resource_link", "name": name, "mimeType": mime})
assert len(users) == len(expect), users
for got, w in zip(users, expect):
    uri = got.pop("uri", None)
    assert got == w, (got, w)
    if w["type"] == "resource_link":
        assert uri and uri.startswith("file:///"), uri
        w["path"] = urllib.parse.unquote(uri[len("file://"):])
links = [w for w in expect if w["type"] == "resource_link"]
for w, (n, _, _, f) in zip(links, [i for _, imgs in want for i in imgs]):
    assert os.path.samefile(w["path"], os.path.join(sdir, "images", f)), (w, f)
    assert open(w["path"], "rb").read() == src[n], ("그림 파일은 받은 바이트 그대로", f)
assert sorted(os.listdir(os.path.join(sdir, "images"))) == ["1.png", "2.jpg", "3.gif", "4.webp"], os.listdir(os.path.join(sdir, "images"))
whole = open(sys.argv[1]).read()
assert all(b not in whole for b in b64.values()), "그림 바이트는 이벤트에 넣지 않는다"
# 원본 in 줄: 보낸 줄 그대로 [글, 그림 …] (base64까지)
sent = []
for r in map(json.loads, open(os.path.join(sdir, "raw.jsonl"))):
    if r.get("dir") == "in" and r["msg"].get("type") == "user":
        sent.append(r["msg"]["message"]["content"])
assert len(sent) == 2, sent
for content, (text, imgs) in zip(sent, want):
    assert content == [{"type": "text", "text": text}] + [{"type": "image", "source": {"type": "base64", "media_type": mime, "data": b64[n]}} for n, mime, _, _ in imgs], content
# claude가 받은 것: 글 블록과 그림 블록 (형식·바이트)
assert len(prompts) == 2, prompts
for p, (text, imgs) in zip(prompts, want):
    assert p["text"] == text, p
    assert p["images"] == [{"mediaType": mime, "sha256": hashlib.sha256(src[n]).hexdigest()} for n, mime, _, _ in imgs], p
# 되돌림: ①은 보낸 배열 그대로, ③은 그림을 다른 형식·데이터로 바꿔 (글·그림 수는 같다). 둘 다 agent_output으로 새지 않았고, 바뀐 그림은 원본 out 줄에만
replays = [m["message"]["content"] for m in fake_out if m.get("type") == "user" and m.get("isReplay")]
assert len(replays) == 2 and replays[0] == sent[0], replays
assert replays[1][0] == sent[1][0] and len(replays[1]) == len(sent[1]), replays[1]
reencoded = [b["source"]["data"] for b in replays[1][1:]]
assert all(b["source"]["media_type"] == "image/jpeg" for b in replays[1][1:]) and not set(reencoded) & set(b64.values()), replays[1]
leaked = [e for e in evs if e["kind"] == "agent_output" and ("무슨 색" in json.dumps(e, ensure_ascii=False) or "그림 셋" in json.dumps(e, ensure_ascii=False))]
assert not leaked, leaked
assert all(d not in whole for d in reencoded), "바뀐 그림도 이벤트에 넣지 않는다"
raw_whole = open(os.path.join(sdir, "raw.jsonl")).read()
assert all(d in raw_whole for d in reencoded), "되돌린 줄은 원본에 그대로"
PY
pass "질문에 붙인 그림: 세션 폴더 images/<n>에 바이트 그대로(번호는 코어를 다시 띄워도 이어진다), 기록은 글 뒤 resource_link, claude에는 [글, base64 그림 …], 원본 in 줄 그대로, 되돌림은 그림을 다시 인코딩해 와도 새지 않음, CLI --image"
# 보낸 글 목록의 그림 (porchr#33): 글마다 기록의 그림 조각(resource_link) 그대로 붙인 차례로, 그림 없는 글·그림을 붙인 적 없는 세션의 글은 칸이 없다
IM2="$("$BIN" new --cwd "$SANDBOX/img")"
"$BIN" prompt "$IM2" "옆 세션의 그림 없는 글" --wait > /dev/null || fail "보낸 글의 그림: 옆 세션 질문"
"$BIN" prompt "$IM" "그림 없는 글" --wait > /dev/null || fail "보낸 글의 그림: 그림 없는 질문"
R="$(rpc prompt_history.list "{\"sessionId\":\"$IM\"}")" || fail "보낸 글의 그림: prompt_history.list: $R"
python3 -I - "$R" "$TMP/img-ev.jsonl" <<'PY' || fail "보낸 글의 그림 (위 오류): $R"
import json, sys
r = json.loads(sys.argv[1])
links = [{k: v for k, v in e["payload"]["content"].items() if k != "type"} for e in map(json.loads, open(sys.argv[2]))
         if e["kind"] == "user_message_chunk" and e["payload"]["content"]["type"] == "resource_link"]
got = [(i["text"], i.get("images")) for i in r["items"]]
assert got == [("그림 없는 글", None), ("그림 셋", links[1:4]), ("[Image #1] 무슨 색?", links[:1]), ("옆 세션의 그림 없는 글", None)], got
PY
pass "보낸 글 목록: 붙여 보낸 그림은 기록의 resource_link 그대로 글과 같이, 그림 없는 글·옆 세션 글은 칸 없음"
"$BIN" stop > /dev/null
unset PORCHR_FAKE_PROMPT_LOG PORCHR_FAKE_OUT_LOG PORCHR_FAKE_REPLAY_REENCODE
export PORCHR_SOCKET="$TMP/core.sock" PORCHR_STATE_DIR="$STATE_BEFORE_IMG"

# --- 로그인 (porchr#6): porchr login은 Claude Code의 `claude auth login`을 이 터미널에서 그대로 띄운다 (인자도 그대로). 환경은 코어가 띄우는
#     claude와 같은 규칙 (CLAUDE*·ANTHROPIC*·HERDR_*·ORCA_*·TMUX·TMUX_PANE은 빼고 [claude] pass_env는 넘긴다: 같은 로그인 자리에 쓰게).
#     표준 입출력은 이 터미널 그대로, 종료 코드도 그대로, 코어는 띄우지 않는다. 가짜 claude는 auth login이면 한 줄을 읽고 fail이면 1로 끝난다 ---
cp "$PORCHR_CONFIG" "$TMP/config-before-login.toml"
LG_ARGV="$TMP/argv-login.log" LG_ENV="$TMP/env-login.log"
: > "$LG_ARGV"; : > "$LG_ENV"
grep -q "꺼져 있음" <<<"$("$BIN" status)" || fail "로그인 장면 앞: 코어가 꺼져 있어야 한다"
code=0
printf 'ok\n' | PORCHR_FAKE_ARGV_LOG="$LG_ARGV" PORCHR_FAKE_ENV_LOG="$LG_ENV" "$BIN" login --email a@b.c > "$TMP/login.out" 2> "$TMP/login.err" || code=$?
[ "$code" = 0 ] || fail "porchr login이 0으로 끝나야 한다 ($code): $(cat "$TMP/login.err")"
grep -qF 'FAKE-LOGIN ["--email", "a@b.c"]' "$TMP/login.out" || fail "claude auth login의 출력이 그대로 (인자도 그대로): $(cat "$TMP/login.out")"
grep -qF 'Login successful.' "$TMP/login.out" || fail "claude가 읽은 줄은 이 터미널의 표준 입력"
[ "$(tail -1 "$LG_ARGV")" = '["auth", "login", "--email", "a@b.c"]' ] || fail "claude에 auth login과 사용자 인자만: $(tail -1 "$LG_ARGV")"
[ "$(tail -1 "$LG_ENV")" = '[]' ] || fail "코어가 claude에 넘기지 않는 환경 변수는 로그인에도 넘기지 않는다: $(tail -1 "$LG_ENV")"
grep -qF "auth login --email a@b.c" "$TMP/login.err" || fail "무엇을 띄우는지 표준 에러에 한 줄: $(cat "$TMP/login.err")"
grep -qF "ANTHROPIC_API_KEY" "$TMP/login.err" || fail "뺀 환경 변수 이름도 그 줄에: $(cat "$TMP/login.err")"
grep -q "꺼져 있음" <<<"$("$BIN" status)" || fail "porchr login은 코어를 띄우지 않는다"
pass "porchr login: claude auth login을 이 터미널에서 (인자·입출력·종료 코드 그대로, 코어가 claude를 띄울 때와 같은 환경 규칙, 띄우는 명령과 뺀 이름을 한 줄), 코어는 띄우지 않는다"
printf "$KO"'[claude]\npass_env = ["CLAUDE_CONFIG_DIR"]\n' > "$PORCHR_CONFIG"
printf 'ok\n' | PORCHR_FAKE_ARGV_LOG="$LG_ARGV" PORCHR_FAKE_ENV_LOG="$LG_ENV" "$BIN" login > /dev/null 2>&1 || fail "pass_env가 있는 porchr login"
[ "$(tail -1 "$LG_ENV")" = '["CLAUDE_CONFIG_DIR"]' ] || fail "[claude] pass_env로 넘긴 이름은 로그인에도 넘긴다: $(tail -1 "$LG_ENV")"
printf "$KO"'[claude]\nnope = 1\n' > "$PORCHR_CONFIG"
printf 'ok\n' | PORCHR_FAKE_ARGV_LOG="$LG_ARGV" PORCHR_FAKE_ENV_LOG="$LG_ENV" "$BIN" login > /dev/null 2> "$TMP/login.err" || fail "설정 파일을 읽지 못해도 로그인은 띄운다: $(cat "$TMP/login.err")"
[ "$(tail -1 "$LG_ENV")" = '[]' ] || fail "설정 파일을 읽지 못하면 코어처럼 pass_env 없이: $(tail -1 "$LG_ENV")"
grep -q "pass_env" "$TMP/login.err" || fail "설정 파일을 읽지 못한 것을 알린다: $(cat "$TMP/login.err")"
cp "$TMP/config-before-login.toml" "$PORCHR_CONFIG"
pass "porchr login: [claude] pass_env로 넘긴 이름은 넘긴다, 설정 파일을 읽지 못하면 코어처럼 pass_env 없이 띄우고 알린다"
code=0
printf 'fail\n' | PORCHR_FAKE_ARGV_LOG="$LG_ARGV" "$BIN" login > /dev/null 2> "$TMP/login.err" || code=$?
[ "$code" = 1 ] || fail "claude auth login의 종료 코드를 그대로 ($code)"
grep -qF "Login failed." "$TMP/login.err" || fail "claude의 표준 에러도 그대로: $(cat "$TMP/login.err")"
# claude auth login이 신호로 끝나면 porchr login도 같은 신호로 끝난다 (띄운 쪽이 신호 종료를 본다: bash의 $?로는 exit 130과 같아 보여
# 파이썬의 returncode로 가른다, 신호면 음수)
login_status() { printf '%s\n' "$1" | PORCHR_FAKE_ARGV_LOG="$LG_ARGV" python3 -I -c 'import subprocess,sys; print(subprocess.run(sys.argv[1:], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode)' "$BIN" login; }
[ "$(login_status int)" = -2 ] || fail "claude가 SIGINT로 끝나면 porchr login도 SIGINT로: $(login_status int)"
[ "$(login_status term)" = -15 ] || fail "claude가 SIGTERM으로 끝나면 porchr login도 SIGTERM으로: $(login_status term)"
[ "$(login_status fail)" = 1 ] || fail "0이 아닌 종료 코드는 그대로"
n="$(wc -l < "$LG_ARGV")"
code=0
"$BIN" login --agent nope > /dev/null 2> "$TMP/login.err" < /dev/null || code=$?
[ "$code" != 0 ] || fail "모르는 에이전트는 오류"
grep -q "nope" "$TMP/login.err" || fail "모르는 에이전트 이름을 알린다: $(cat "$TMP/login.err")"
[ "$(wc -l < "$LG_ARGV")" = "$n" ] || fail "모르는 에이전트면 claude를 띄우지 않는다"
code=0
PORCHR_CLAUDE_BIN="$TMP/no-such-claude" "$BIN" login > /dev/null 2> "$TMP/login.err" < /dev/null || code=$?
[ "$code" != 0 ] || fail "claude가 없으면 오류"
grep -q "no-such-claude" "$TMP/login.err" || fail "claude가 없으면 찾은 이름을 알린다: $(cat "$TMP/login.err")"
grep -q "꺼져 있음" <<<"$("$BIN" status)" || fail "porchr login은 코어를 띄우지 않는다 (실패해도)"
pass "porchr login: claude의 종료 코드·신호·표준 에러 그대로, 모르는 에이전트·claude가 없으면 알린다"

# --- 세션 agent spec (모델·effort). 무엇이 이기나: 세션에서 고른 값 → 설정 파일 [claude] default_model·default_effort → 없음 (넘기지 않는다).
#     설정 파일 값은 처음 띄울 때 세션에 남고 띄우기 전에는 출처 config로 보인다. 띄울 때 --model·--effort (agent_launch 갈래 model·effort와
#     출처), 이어 갈 때도 spec으로. porchr new --model --effort, 받을 수 없는 값은 BAD_SPEC. 모델 목록 available_models (initialize 답의
#     models[]: 코어가 에이전트마다 기억해 새 세션에 낸다, 코어를 다시 띄워도). session.spec.set: 떠 있지 않으면 다음에 띄울 때, 쉬면 바로
#     set_model → apply_flag_settings → get_settings, 턴 중이면 그 턴 끝에 다음 질문보다 먼저, 거절하면 되돌림, 겹쳐 불러도 차례가 섞이지
#     않는다. 맞대기 (effort 잘림, claude가 스스로 바꾼 모델: 덮어쓰지 않고 다르다고만). sub·흐름 단계·fork는 물려받는다 ---
"$BIN" stop > /dev/null
STATE_BEFORE_SPEC="$PORCHR_STATE_DIR" CONFIG_BEFORE_SPEC="$PORCHR_CONFIG"
export PORCHR_SOCKET="$TMP/core-spec.sock" PORCHR_STATE_DIR="$TMP/state-spec" PORCHR_CONFIG="$TMP/config-spec.toml"
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl" PORCHR_FAKE_ARGV_LOG="$TMP/argv-spec.log" PORCHR_FAKE_SCRIPT_DIR="$TMP/script-spec"
unset PORCHR_FAKE_LIMIT PORCHR_FAKE_DELAY PORCHR_FAKE_MCP_CALLS PORCHR_FAKE_MCP_CALLS_AFTER_CLEAR PORCHR_FAKE_PEER PORCHR_FAKE_OLD_CLI \
  PORCHR_FAKE_EXIT_DELAY PORCHR_FAKE_ANSWER_MODEL PORCHR_FAKE_EFFORT PORCHR_FAKE_CONTROL_LOG PORCHR_FAKE_PROMPT_LOG PORCHR_FAKE_MCP_LOG
mkdir -p "$PORCHR_FAKE_SCRIPT_DIR" "$SANDBOX/spec" "$SANDBOX/spec-turn" "$SANDBOX/spec-sub" "$SANDBOX/spec-flow" "$SANDBOX/spec-cli"
: > "$PORCHR_FAKE_ARGV_LOG"
SPS="$PORCHR_STATE_DIR/sessions"
# session.list의 그 세션 spec / session.json의 spec 칸 / 그 세션의 agent_spec 이벤트 / 마지막 agent_launch의 model·effort 갈래
spec_of() { rpc session.list '{}' | python3 -I -c 'import json,sys; print(json.dumps(next(i for i in json.load(sys.stdin) if i["sessionId"]==sys.argv[1]).get("spec")))' "$1"; }
smeta() { python3 -I -c 'import json,sys; m=json.load(open(sys.argv[1])); print(json.dumps({k: m[k] for k in ("model","modelOrigin","effort","effortOrigin") if k in m}))' "$SPS/$1/session.json"; }
spec_evs() { "$BIN" events "$1" | python3 -I -c 'import json,sys; [print(json.dumps(e["payload"], ensure_ascii=False, separators=(",", ":"))) for e in map(json.loads, sys.stdin) if e["kind"]=="agent_spec"]'; }
launch_spec() { "$BIN" events "$1" | python3 -I -c '
import json, sys
l = [e["payload"] for e in map(json.loads, sys.stdin) if e["kind"] == "agent_launch"][-1]
g = [a["group"] for a in l["args"]]
assert "model" not in g or "effort" not in g or g.index("effort") == g.index("model") + 1, g
assert all(g.index(x) < g.index("prompt_suggestions") for x in ("model", "effort") if x in g), g
print(json.dumps([[a["group"], a["args"], a.get("origin")] for a in l["args"] if a["group"] in ("model", "effort")], ensure_ascii=False))'; }
argv_of() { grep -F "$1" "$PORCHR_FAKE_ARGV_LOG" | tail -1; }
argv_n() { grep -cF "$1" "$PORCHR_FAKE_ARGV_LOG" || true; }
# 원본의 차례: in 제어 요청(모델·effort·설정 묻기)과 사용자 글(user), out 턴 끝(result)
spec_seq() { python3 -I - "$SPS/$1/raw.jsonl" <<'PY'
import json, sys
seq = []
for l in open(sys.argv[1]):
    r = json.loads(l)
    m = r.get("msg")
    if not isinstance(m, dict):
        continue
    if r.get("dir") == "in" and m.get("type") == "control_request" and m["request"].get("subtype") in ("set_model", "apply_flag_settings", "get_settings"):
        req = m["request"]
        arg = req.get("model") if req["subtype"] == "set_model" else (req.get("settings") or {}).get("effortLevel") if req["subtype"] == "apply_flag_settings" else None
        seq.append(req["subtype"] + (f"={arg}" if arg is not None else ""))
    elif r.get("dir") == "in" and m.get("type") == "user":
        seq.append("user")
    elif r.get("dir") == "out" and m.get("type") == "result":
        seq.append("result")
print(" ".join(seq))
PY
}
models_of() { "$BIN" events "$1" | python3 -I -c 'import json,sys; m=[e["payload"]["models"] for e in map(json.loads, sys.stdin) if e["kind"]=="available_models"]; print(json.dumps(m[-1], ensure_ascii=False) if m else "")'; }
spec_ends() { "$BIN" events "$1" | grep -c '"kind":"turn_ended"' || true; }
spec_set() { rpcu session.spec.set "$1"; }

# ① 설정 파일 기본값: 띄우기 전에는 출처 config로 보이고 세션에 남지 않는다. 처음 띄울 때 --model·--effort로 넘기고 세션에 남긴다
printf "$KO"'[claude]\ndefault_model = "sonnet"\ndefault_effort = "medium"\n' > "$PORCHR_CONFIG"
SP1="$("$BIN" new --cwd "$SANDBOX/spec")"
same "$(spec_of "$SP1")" '{"model":"sonnet","modelOrigin":"config","effort":"medium","effortOrigin":"config"}' || fail "띄우기 전 spec은 띄울 때 쓸 설정 파일 값을 출처 config로: $(spec_of "$SP1")"
same "$(smeta "$SP1")" '{}' || fail "설정 파일 값은 만들 때가 아니라 처음 띄울 때 세션에 남는다: $(smeta "$SP1")"
"$BIN" prompt "$SP1" "하나" --wait > /dev/null
argv_of "$SP1" | grep -qF '"--model", "sonnet", "--effort", "medium"' || fail "띄울 때 --model·--effort: $(argv_of "$SP1")"
same "$(launch_spec "$SP1")" '[["model",["--model","sonnet"],"config"],["effort",["--effort","medium"],"config"]]' || fail "agent_launch 갈래 model·effort와 출처: $(launch_spec "$SP1")"
same "$(smeta "$SP1")" '{"model":"sonnet","modelOrigin":"config","effort":"medium","effortOrigin":"config"}' || fail "처음 띄울 때 설정 파일 값을 세션에 남긴다: $(smeta "$SP1")"
same "$(spec_of "$SP1")" '{"model":"sonnet","modelOrigin":"config","effort":"medium","effortOrigin":"config"}' || fail "띄운 뒤 맞대기 (sonnet은 claude-sonnet-5-5로 풀려 같다): $(spec_of "$SP1")"
python3 -I - "$(models_of "$SP1")" "$ROOT/fixtures/claude/control_initialize.jsonl" <<'PY' || fail "모델 목록: initialize 답의 models[] 그대로의 차례"
import json, sys
got = json.loads(sys.argv[1])
rec = [json.loads(l).get("msg") or {} for l in open(sys.argv[2])]
want = next(m["response"]["response"]["models"] for m in rec if m.get("type") == "control_response" and "models" in (m["response"].get("response") or {}))
assert [m["value"] for m in got] == [m["value"] for m in want], got
s46 = next(m for m in got if m["value"] == "claude-sonnet-4-6")
assert s46 == {"value": "claude-sonnet-4-6", "displayName": "Sonnet 4.6", "description": "Efficient for routine tasks", "resolvedModel": "claude-sonnet-4-6",
               "supportsEffort": True, "effortLevels": ["low", "medium", "high", "max"]}, s46
h45 = next(m for m in got if m["value"] == "claude-haiku-4-5-20251001")
assert "supportsEffort" not in h45 and "effortLevels" not in h45, h45
PY
[ -f "$PORCHR_STATE_DIR/models.json" ] || fail "모델 목록은 state 폴더 models.json에 남긴다"
pass "spec: 설정 파일 기본값은 띄우기 전 출처 config로 보이고 처음 띄울 때 --model·--effort로 넘기며 세션에 남긴다, 모델 목록 available_models"

# ② 설정 파일을 고치면 아직 띄우지 않은 세션부터: 띄운 세션은 그대로, 새 세션은 만들 때 기억한 모델 목록을 commands 다음에 받는다
printf "$KO"'[claude]\ndefault_model = "haiku"\n' > "$PORCHR_CONFIG"
SP2="$("$BIN" new --cwd "$SANDBOX/spec")"
wait_for 'same "$(spec_of "$SP2")" "{\"model\":\"haiku\",\"modelOrigin\":\"config\"}"' || fail "설정 파일을 고치면 띄우기 전 세션의 spec이 따른다: $(spec_of "$SP2")"
same "$(spec_of "$SP1")" '{"model":"sonnet","modelOrigin":"config","effort":"medium","effortOrigin":"config"}' || fail "띄운 세션의 spec은 설정 파일을 고쳐도 그대로: $(spec_of "$SP1")"
python3 -I -c 'import sys; k=sys.argv[1].split(); assert k[:2] == ["available_commands_update", "available_models"], k' "$("$BIN" events "$SP2" | python3 -I -c 'import json,sys; print(" ".join(json.loads(l)["kind"] for l in sys.stdin))')" || fail "새 세션은 기억한 명령 목록 다음에 모델 목록: $("$BIN" events "$SP2" | head -3)"
pass "spec: 설정 파일을 고치면 띄우기 전 세션부터 (띄운 세션은 그대로), 새 세션에 기억한 모델 목록"

# ③ porchr new --model --effort (출처 session, 만들 때 세션에 남긴다), 코어를 다시 띄워도 모델 목록이 남는다, 받을 수 없는 값
"$BIN" stop > /dev/null
SP3="$("$BIN" new --cwd "$SANDBOX/spec" --model opus --effort high)"
same "$(smeta "$SP3")" '{"model":"opus","modelOrigin":"session","effort":"high","effortOrigin":"session"}' || fail "porchr new --model --effort는 만들 때 세션에: $(smeta "$SP3")"
same "$(spec_of "$SP3")" '{"model":"opus","modelOrigin":"session","effort":"high","effortOrigin":"session"}' || fail "세션에서 고른 값이 설정 파일보다 이긴다: $(spec_of "$SP3")"
[ -n "$(models_of "$SP3")" ] || fail "코어를 다시 띄워도 기억한 모델 목록을 새 세션에 낸다"
OUT="$("$BIN" new --cwd "$SANDBOX/spec" --effort turbo 2>&1)" && fail "모르는 effort로는 만들지 않는다"
grep -q "turbo" <<<"$OUT" || fail "모르는 effort를 알린다: $OUT"
OUT="$(rpc session.create "{\"agent\":\"claude\",\"cwd\":\"$SANDBOX/spec\",\"model\":\"\"}")" && fail "빈 모델로는 만들지 않는다"
grep -q '"code": 1034' <<<"$OUT" || fail "빈 모델은 BAD_SPEC: $OUT"
for bad in "{\"sessionId\":\"$SP3\"}" "{\"sessionId\":\"$SP3\",\"effort\":\"turbo\"}" "{\"sessionId\":\"$SP3\",\"model\":\"\"}"; do
  OUT="$(spec_set "$bad")" && fail "session.spec.set $bad은 받지 않는다"
  grep -q '"code": 1034' <<<"$OUT" || fail "session.spec.set $bad은 BAD_SPEC: $OUT"
done
same "$(spec_of "$SP3")" '{"model":"opus","modelOrigin":"session","effort":"high","effortOrigin":"session"}' || fail "받지 않은 값은 spec을 바꾸지 않는다: $(spec_of "$SP3")"
[ -z "$(spec_evs "$SP3")" ] || fail "받지 않은 값은 agent_spec을 남기지 않는다: $(spec_evs "$SP3")"
pass "spec: porchr new --model --effort (출처 session), 코어를 다시 띄워도 모델 목록, 빈 값·모르는 effort·바꿀 칸 없음은 BAD_SPEC"

# ④ 떠 있지 않으면 다음에 띄울 때 실행 인자로 (보내지 않는다)
OUT="$(spec_set "{\"sessionId\":\"$SP3\",\"effort\":\"low\"}")" || fail "띄우기 전 spec.set: $OUT"
python3 -I -c '
import json, sys
r = json.loads(sys.argv[1])
assert r["delivery"] == "next_launch" and "reported" not in r, r
assert r["spec"] == {"model": "opus", "modelOrigin": "session", "effort": "low", "effortOrigin": "session"}, r' "$OUT" || fail "띄우기 전이면 next_launch: $OUT"
same "$(spec_evs "$SP3")" '{"phase":"requested","spec":{"effort":"low"},"previous":{"effort":"high"},"by":"e2e","delivery":"next_launch"}' || fail "agent_spec requested (바꾼 칸만, 앞 값, 누가, 언제): $(spec_evs "$SP3")"
"$BIN" prompt "$SP3" "셋 하나" --wait > /dev/null
argv_of "$SP3" | grep -qF '"--model", "opus", "--effort", "low"' || fail "바꾼 spec으로 띄운다: $(argv_of "$SP3")"
same "$(launch_spec "$SP3")" '[["model",["--model","opus"],"session"],["effort",["--effort","low"],"session"]]' || fail "세션에서 고른 값의 출처 session: $(launch_spec "$SP3")"
[ "$(spec_seq "$SP3" | grep -o 'set_model\|apply_flag_settings' | wc -l | tr -d ' ')" = 0 ] || fail "다음에 띄울 때로 간 값은 제어 요청으로 보내지 않는다: $(spec_seq "$SP3")"
pass "spec.set: 떠 있지 않으면 next_launch (requested 이벤트, 다음에 띄울 때 실행 인자로)"

# ⑤ 쉬면 바로: set_model → apply_flag_settings(모델을 바꾸면 spec의 effort도) → get_settings, 답을 기다려 RPC에 답. effort만이면 set_model 없이
OUT="$(spec_set "{\"sessionId\":\"$SP3\",\"model\":\"sonnet\"}")" || fail "쉬는 세션 spec.set: $OUT"
python3 -I -c '
import json, sys
r = json.loads(sys.argv[1])
assert r["delivery"] == "now", r
assert r["spec"] == {"model": "sonnet", "modelOrigin": "session", "effort": "low", "effortOrigin": "session"}, r
assert r["reported"] == {"model": "claude-sonnet-5-5", "effort": "low"}, r' "$OUT" || fail "쉬면 바로 보내고 알린 값: $OUT"
[ "$(spec_seq "$SP3" | awk '{print $(NF-2), $(NF-1), $NF}')" = "set_model=sonnet apply_flag_settings=low get_settings" ] || fail "set_model → spec의 effort → get_settings 한 번: $(spec_seq "$SP3")"
spec_evs "$SP3" | tail -2 | head -1 | grep -qF '"delivery":"now"' || fail "requested의 delivery now: $(spec_evs "$SP3")"
same "$(spec_evs "$SP3" | tail -1)" '{"phase":"applied","spec":{"model":"sonnet","effort":"low"},"reported":{"model":"claude-sonnet-5-5","effort":"low"}}' || fail "agent_spec applied (보낸 값과 알린 값): $(spec_evs "$SP3" | tail -1)"
# 첫 턴 뒤의 set_model은 Claude Code가 /model 로컬 명령으로 기록한다 (다음 사용자 글 앞에 붙어 모델에게 간다): 그 되돌림 줄은 그대로 보인다
"$BIN" events "$SP3" > "$TMP/spec-model-record.jsonl"
python3 -I - "$TMP/spec-model-record.jsonl" <<'PY' || fail "/model 기록 줄은 agent_output cli_text로 그대로: $(grep -c agent_output "$TMP/spec-model-record.jsonl")"
import json, sys
outs = [e["payload"] for e in map(json.loads, open(sys.argv[1])) if e["kind"] == "agent_output"]
rec = [o for o in outs if "Set model to" in (o.get("text") or "")]
assert len(rec) == 1, outs
assert rec[0]["kind"] == "cli_text" and rec[0]["text"] == "<local-command-stdout>Set model to `sonnet (claude-sonnet-5-5)`</local-command-stdout>", rec
assert rec[0]["raw"]["local_command_run"] == {"command": "model", "args": "sonnet"}, rec
PY
spec_set "{\"sessionId\":\"$SP3\",\"effort\":\"high\"}" > /dev/null || fail "effort만 바꾸기"
[ "$(spec_seq "$SP3" | awk '{print $(NF-2), $(NF-1), $NF}')" = "get_settings apply_flag_settings=high get_settings" ] || fail "effort만이면 set_model 없이: $(spec_seq "$SP3")"
pass "spec.set: 쉬면 바로 set_model → apply_flag_settings → get_settings (모델을 바꾸면 effort도 다시), effort만이면 set_model 없이, 첫 턴 뒤 /model 기록은 그대로 보인다"

# ⑥ 거절: CLI의 글 그대로 AGENT_REFUSED, spec을 앞 값으로 되돌리고 rejected. 그 모델이 받지 않는 effort는 BAD_SPEC. 모델을 바꿔
#    effort가 잘렸으면 spec은 그대로 effortDiffers
OUT="$(spec_set "{\"sessionId\":\"$SP3\",\"model\":\"no-such-model\"}")" && fail "claude가 거절한 모델은 오류"
grep -q '"code": 1024' <<<"$OUT" || fail "거절은 AGENT_REFUSED: $OUT"
grep -qF "Model 'no-such-model' not found" <<<"$OUT" || fail "거절 글은 claude의 글 그대로: $OUT"
same "$(spec_of "$SP3")" '{"model":"sonnet","modelOrigin":"session","effort":"high","effortOrigin":"session"}' || fail "거절하면 앞 값으로 되돌린다: $(spec_of "$SP3")"
same "$(spec_evs "$SP3" | tail -1)" "{\"phase\":\"rejected\",\"spec\":{\"model\":\"sonnet\"},\"failed\":[\"model\"],\"error\":\"Model 'no-such-model' not found\"}" || fail "agent_spec rejected: $(spec_evs "$SP3" | tail -1)"
[ "$(spec_seq "$SP3" | awk '{print $(NF-2), $(NF-1), $NF}')" = "set_model=no-such-model apply_flag_settings=high get_settings" ] || fail "모델과 spec의 effort는 한 번에 보내고 답을 받은 뒤 지금 값을 묻는다 (거절해도): $(spec_seq "$SP3")"
# 그 모델이 알린 단계(supportedEffortLevels)에 없는 effort는 고를 수 없다 (Claude는 모르는 단계도 성공으로 답하고 버린다)
OUT="$(spec_set "{\"sessionId\":\"$SP3\",\"model\":\"claude-sonnet-4-6\",\"effort\":\"xhigh\"}")" && fail "그 모델이 받지 않는 effort는 오류"
grep -q '"code": 1034' <<<"$OUT" || fail "그 모델이 받지 않는 effort는 BAD_SPEC: $OUT"
same "$(spec_of "$SP3")" '{"model":"sonnet","modelOrigin":"session","effort":"high","effortOrigin":"session"}' || fail "BAD_SPEC이면 spec은 그대로: $(spec_of "$SP3")"
[ "$(spec_seq "$SP3" | awk '{print $(NF-2), $(NF-1), $NF}')" = "set_model=no-such-model apply_flag_settings=high get_settings" ] || fail "BAD_SPEC이면 보내지 않는다: $(spec_seq "$SP3")"
# 모델만 바꿔 spec의 effort가 그 모델에서 잘리면 spec은 그대로 두고 effortDiffers
spec_set "{\"sessionId\":\"$SP3\",\"effort\":\"xhigh\"}" > /dev/null || fail "sonnet은 xhigh를 받는다"
OUT="$(spec_set "{\"sessionId\":\"$SP3\",\"model\":\"claude-sonnet-4-6\"}")" || fail "잘리는 effort: $OUT"
python3 -I -c '
import json, sys
r = json.loads(sys.argv[1])
assert r["spec"]["effort"] == "xhigh" and r["spec"].get("effortDiffers") is True and "modelDiffers" not in r["spec"], r
assert r["reported"] == {"model": "claude-sonnet-4-6", "effort": "high"}, r' "$OUT" || fail "effort가 잘리면 spec은 그대로 두고 effortDiffers: $OUT"
spec_evs "$SP3" | tail -1 | grep -qF '"effortDiffers":true' || fail "applied에도 effortDiffers: $(spec_evs "$SP3" | tail -1)"
same "$(spec_of "$SP3")" '{"model":"claude-sonnet-4-6","modelOrigin":"session","effort":"xhigh","effortOrigin":"session","effortDiffers":true}' || fail "SessionInfo.spec.effortDiffers: $(spec_of "$SP3")"
spec_set "{\"sessionId\":\"$SP3\",\"effort\":\"max\"}" > /dev/null || fail "받는 effort로"
same "$(spec_of "$SP3")" '{"model":"claude-sonnet-4-6","modelOrigin":"session","effort":"max","effortOrigin":"session"}' || fail "다시 맞으면 effortDiffers가 사라진다: $(spec_of "$SP3")"
pass "spec.set: 거절하면 AGENT_REFUSED(글 그대로)·되돌림·rejected, 그 모델이 받지 않는 effort는 BAD_SPEC, 모델을 바꿔 effort가 잘리면 spec은 그대로 effortDiffers"

# ⑦ 두 클라이언트가 겹쳐 불러도 한 번의 보내기가 끝난 뒤 다음 것
spec_set "{\"sessionId\":\"$SP3\",\"effort\":\"low\"}" > "$TMP/spec-a.out" &
PA=$!
spec_set "{\"sessionId\":\"$SP3\",\"effort\":\"medium\"}" > "$TMP/spec-b.out" &
PB=$!
wait "$PA" || fail "겹친 spec.set 하나: $(cat "$TMP/spec-a.out")"
wait "$PB" || fail "겹친 spec.set 둘: $(cat "$TMP/spec-b.out")"
TAIL="$(spec_seq "$SP3" | awk '{print $(NF-3), $(NF-2), $(NF-1), $NF}')"
python3 -I -c '
import sys
t = sys.argv[1].split()
assert t[1] == "get_settings" and t[3] == "get_settings" and {t[0], t[2]} == {"apply_flag_settings=low", "apply_flag_settings=medium"}, t' "$TAIL" || fail "겹쳐 불러도 보내기와 묻기가 섞이지 않는다: $TAIL"
LAST="$(awk '{print $3}' <<<"$TAIL")"
[ "$(spec_of "$SP3" | python3 -I -c 'import json,sys; print("apply_flag_settings=" + json.load(sys.stdin)["effort"])')" = "$LAST" ] || fail "spec은 나중에 보낸 값: $(spec_of "$SP3") / $TAIL"
pass "spec.set: 두 클라이언트가 겹쳐 불러도 차례가 섞이지 않는다"

# ⑧ claude가 스스로 바꾼 모델(/model)은 spec에 넣지 않고 덮어쓰지 않는다: 다음 init에서 맞대어 modelDiffers
spec_set "{\"sessionId\":\"$SP3\",\"model\":\"sonnet\",\"effort\":\"low\"}" > /dev/null || fail "sonnet으로"
N="$(spec_seq "$SP3" | wc -w | tr -d ' ')"
"$BIN" prompt "$SP3" "/model haiku" --wait > /dev/null
"$BIN" prompt "$SP3" "셋 둘" --wait > /dev/null
wait_for 'spec_of "$SP3" | grep -q modelDiffers' || fail "claude가 모델을 바꾸면 맞대어 modelDiffers: $(spec_of "$SP3")"
same "$(spec_of "$SP3")" '{"model":"sonnet","modelOrigin":"session","effort":"low","effortOrigin":"session","modelDiffers":true}' || fail "spec 모델은 그대로: $(spec_of "$SP3")"
spec_seq "$SP3" | cut -d' ' -f$((N + 1))- | grep -q 'set_model\|apply_flag_settings' && fail "porchr가 다시 덮어쓰지 않는다: $(spec_seq "$SP3")"
pass "맞대기: claude가 스스로 바꾼 모델은 spec에 넣지 않고 덮어쓰지 않는다 (modelDiffers)"

# ⑨ 코어를 다시 띄워 이어 갈 때·닫힌 세션도 spec으로 띄운다 (닫혔으면 next_launch)
N="$(argv_n "$SP1")"
"$BIN" prompt "$SP1" "둘" --wait > /dev/null
[ "$(argv_n "$SP1")" = $((N + 1)) ] || fail "SP1을 다시 띄웠다"
argv_of "$SP1" | grep -qF '"--resume"' || fail "이어 가기: $(argv_of "$SP1")"
argv_of "$SP1" | grep -qF '"--model", "sonnet", "--effort", "medium"' || fail "코어를 다시 띄워 이어 갈 때도 spec으로 (설정 파일을 고쳤어도): $(argv_of "$SP1")"
"$BIN" close "$SP1" > /dev/null
OUT="$(spec_set "{\"sessionId\":\"$SP1\",\"effort\":\"xhigh\"}")" || fail "닫힌 세션 spec.set: $OUT"
grep -q '"delivery": "next_launch"' <<<"$OUT" || fail "닫힌 세션은 next_launch: $OUT"
"$BIN" prompt "$SP1" "셋" --wait > /dev/null
argv_of "$SP1" | grep -qF '"--model", "sonnet", "--effort", "xhigh"' || fail "닫힌 세션을 이어 갈 때 바꾼 spec으로: $(argv_of "$SP1")"
same "$(launch_spec "$SP1")" '[["model",["--model","sonnet"],"config"],["effort",["--effort","xhigh"],"session"]]' || fail "칸마다 출처: $(launch_spec "$SP1")"
pass "spec: 이어 갈 때도 spec으로 띄운다 (코어 다시 띄우기·닫힌 세션은 next_launch)"

# ⑩ sub는 만들 때 부모의 spec을 물려받는다: 부모가 아직 정하지 않았으면 지금 정해 같이 (설정 파일 값). 그 뒤 부모를 바꿔도 그대로
SPM="$("$BIN" new --cwd "$SANDBOX/spec-sub")"
SUB1="$("$BIN" new --cwd "$SANDBOX/spec-sub" --parent "$SPM")"
same "$(smeta "$SPM")" '{"model":"haiku","modelOrigin":"config"}' || fail "sub를 만들면 정하지 않은 부모도 지금 정한다: $(smeta "$SPM")"
same "$(smeta "$SUB1")" '{"model":"haiku","modelOrigin":"config"}' || fail "sub는 부모의 spec을 물려받는다: $(smeta "$SUB1")"
SUB2="$("$BIN" new --cwd "$SANDBOX/spec-sub" --parent "$SPM" --effort low)"
same "$(smeta "$SUB2")" '{"model":"haiku","modelOrigin":"config","effort":"low","effortOrigin":"session"}' || fail "준 칸은 sub 자기 값, 나머지는 부모: $(smeta "$SUB2")"
spec_set "{\"sessionId\":\"$SPM\",\"model\":\"opus\"}" > /dev/null || fail "부모 바꾸기"
SUB3="$("$BIN" new --cwd "$SANDBOX/spec-sub" --parent "$SPM")"
same "$(smeta "$SUB3")" '{"model":"opus","modelOrigin":"session"}' || fail "그 뒤 만든 sub는 바뀐 부모의 것: $(smeta "$SUB3")"
same "$(smeta "$SUB1")" '{"model":"haiku","modelOrigin":"config"}' || fail "먼저 만든 sub는 부모를 바꿔도 그대로: $(smeta "$SUB1")"
"$BIN" prompt "$SUB1" "sub 하나" --wait > /dev/null
argv_of "$SUB1" | grep -qF '"--model", "haiku"' || fail "sub는 물려받은 spec으로 띄운다: $(argv_of "$SUB1")"
argv_of "$SUB1" | grep -qF -- '--effort' && fail "정하지 않은 칸은 넘기지 않는다: $(argv_of "$SUB1")"
pass "spec: sub는 만들 때 부모의 spec을 물려받는다 (정하지 않은 부모는 지금 정해 같이, 그 뒤 부모를 바꿔도 그대로)"

# ⑪ 흐름 다음 단계·fork도 물려받는다
SPF="$("$BIN" new --cwd "$SANDBOX/spec-flow" --model opus --effort high)"
"$BIN" prompt "$SPF" "흐름 하나" --wait > /dev/null
"$BIN" handoff "$SPF" "spec 보고" > /dev/null || fail "사용자가 넘기기"
next_step() { rpc session.list '{}' | python3 -I -c 'import json,sys; print(" ".join(i["sessionId"] for i in json.load(sys.stdin) if i["cwd"].endswith("/spec-flow") and i["sessionId"]!=sys.argv[1] and not i.get("parentSessionId")))' "$SPF"; }
wait_for '[ -n "$(next_step)" ]' || fail "넘기면 다음 단계 세션: $("$BIN" ls)"
SPF2="$(next_step)"
same "$(smeta "$SPF2")" '{"model":"opus","modelOrigin":"session","effort":"high","effortOrigin":"session"}' || fail "흐름 다음 단계는 앞 단계의 spec을 물려받는다: $(smeta "$SPF2")"
wait_for '[ "$(spec_ends "$SPF2")" = 1 ]' || fail "다음 단계의 첫 턴"
argv_of "$SPF2" | grep -qF '"--model", "opus", "--effort", "high"' || fail "다음 단계는 물려받은 spec으로 띄운다: $(argv_of "$SPF2")"
OUT="$(rpc session.fork "{\"sessionId\":\"$SPF\"}")" || fail "fork: $OUT"
FK="$(python3 -I -c 'import json,sys; print(json.loads(sys.argv[1])["sessionId"])' "$OUT")"
same "$(smeta "$FK")" '{"model":"opus","modelOrigin":"session","effort":"high","effortOrigin":"session"}' || fail "fork는 같은 대화를 잇는 것이라 물려받는다: $(smeta "$FK")"
pass "spec: 흐름 다음 단계·fork는 앞 세션의 spec을 물려받는다"

# ⑫ 띄울 때 맞대기: 받아들였지만 알린 effort가 다르면 (effort를 받지 않는 모델) effortDiffers. 설정 파일의 모르는 effort는 띄우지 않는다
SPH="$("$BIN" new --cwd "$SANDBOX/spec" --model claude-haiku-4-5-20251001 --effort high)"
"$BIN" prompt "$SPH" "넷" --wait > /dev/null
wait_for 'spec_of "$SPH" | grep -q effortDiffers' || fail "띄울 때 맞대어 effortDiffers: $(spec_of "$SPH")"
spec_of "$SPH" | grep -q modelDiffers && fail "풀린 이름이 같은 모델은 다르지 않다: $(spec_of "$SPH")"
printf "$KO"'[claude]\ndefault_effort = "turbo"\n' > "$PORCHR_CONFIG"
SPX="$("$BIN" new --cwd "$SANDBOX/spec")"
OUT="$("$BIN" prompt "$SPX" "다섯" --wait 2>&1)" && fail "설정 파일의 모르는 effort로는 띄우지 않는다"
grep -q "turbo" <<<"$OUT" || fail "설정 파일의 모르는 effort를 알린다: $OUT"
[ "$(argv_n "$SPX")" = 0 ] || fail "claude를 띄우지 않는다: $(argv_of "$SPX")"
printf "$KO"'[claude]\ndefault_model = "haiku"\n' > "$PORCHR_CONFIG"
pass "맞대기: 띄울 때 effort가 다르면 effortDiffers, 설정 파일의 모르는 effort로는 띄우지 않는다"

# ⑬ 턴 중이면 pending: 그 턴이 끝나면 다음 질문(우편함 글)보다 먼저 보낸다
"$BIN" stop > /dev/null
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/permission_stdio.jsonl"
script() { printf '%s' "$2" > "$PORCHR_FAKE_SCRIPT_DIR/$1.json"; }
script spec-turn.1 '{"reply":"턴 뒤에 받은 글의 답"}'
SP4="$("$BIN" new --cwd "$SANDBOX/spec-turn")"
"$BIN" prompt "$SP4" "권한이 필요한 일" --wait > "$TMP/spec-turn.txt" &
P=$!
wait_state "$SP4" awaiting_permission || fail "권한 대기 턴: $("$BIN" ls)"
OUT="$(spec_set "{\"sessionId\":\"$SP4\",\"effort\":\"max\"}")" || fail "턴 중 spec.set: $OUT"
python3 -I -c '
import json, sys
r = json.loads(sys.argv[1])
assert r["delivery"] == "turn_end" and "reported" not in r, r
assert r["spec"] == {"model": "haiku", "modelOrigin": "config", "effort": "max", "effortOrigin": "session", "pending": True}, r' "$OUT" || fail "턴 중이면 turn_end, spec.pending: $OUT"
same "$(spec_of "$SP4")" '{"model":"haiku","modelOrigin":"config","effort":"max","effortOrigin":"session","pending":true}' || fail "SessionInfo.spec.pending: $(spec_of "$SP4")"
"$BIN" send "$SP4" "턴 뒤에 온 글" > /dev/null
answer allow "$SP4" || fail "허락"
wait "$P" || fail "첫 턴: $(cat "$TMP/spec-turn.txt")"
wait_for '[ "$(spec_ends "$SP4")" = 2 ]' || fail "우편함 글의 턴: $("$BIN" ls)"
[ "$(spec_seq "$SP4" | sed 's/^.*\(result .* result\)$/\1/')" = "result apply_flag_settings=max get_settings user result" ] || fail "턴이 끝나면 다음 질문보다 먼저 보낸다: $(spec_seq "$SP4")"
same "$(spec_of "$SP4")" '{"model":"haiku","modelOrigin":"config","effort":"max","effortOrigin":"session"}' || fail "보낸 뒤 pending이 사라진다: $(spec_of "$SP4")"
"$BIN" events "$SP4" | python3 -I -c '
import json, sys
k = [(e["kind"], e["payload"].get("phase")) for e in map(json.loads, sys.stdin)]
ends = [i for i, x in enumerate(k) if x[0] == "turn_ended"]
req = k.index(("agent_spec", "requested"))
app = k.index(("agent_spec", "applied"))
assert req < ends[0] < app < ends[1], k' || fail "requested는 턴 중에, applied는 그 턴 끝과 다음 턴 사이에: $("$BIN" events "$SP4" | python3 -I -c 'import json,sys; print(" ".join(json.loads(l)["kind"] for l in sys.stdin))')"
spec_evs "$SP4" | head -1 | grep -qF '"delivery":"turn_end"' || fail "requested의 delivery turn_end: $(spec_evs "$SP4")"
pass "spec.set: 턴 중이면 pending, 그 턴이 끝나면 다음 질문(우편함 글)보다 먼저 보낸다"

# ⑭ CLI: porchr spec <세션> (칸이 없으면 보기, 있으면 session.spec.set: spec 창과 같은 길), porchr mode <세션> [모드] (모드가 없으면 Shift+Tab처럼
#    다음 모드 = session.permission_mode.set, 모드를 주면 spec 창과 같은 길). 글 출력과 --json, 거절은 CLI의 글 그대로 종료 코드 1
"$BIN" stop > /dev/null
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl"
SPC="$("$BIN" new --cwd "$SANDBOX/spec-cli" --permission-mode manual)"
OUT="$("$BIN" spec "${SPC:0:8}")" || fail "porchr spec 보기: $OUT"
[ "$OUT" = "model haiku (설정 파일) · effort 넘기지 않음 · permission manual" ] || fail "porchr spec 보기 (띄우기 전: 설정 파일 값과 출처): $OUT"
OUT="$("$BIN" spec "$SPC" --effort low)" || fail "porchr spec --effort: $OUT"
[ "$OUT" = "$(printf 'model haiku (설정 파일) · effort low (세션 옵션)\n다음에 띄울 때 넘김')" ] || fail "porchr spec 바꾸기 (떠 있지 않으면 다음에 띄울 때): $OUT"
code=0; "$BIN" spec "$SPC" --effort turbo > /dev/null 2> "$TMP/spec-cli.err" || code=$?
[ "$code" = 1 ] && grep -q "turbo" "$TMP/spec-cli.err" || fail "받을 수 없는 effort는 종료 코드 1과 까닭: $code $(cat "$TMP/spec-cli.err")"
same "$("$BIN" spec "$SPC" --json)" '{"spec":{"model":"haiku","modelOrigin":"config","effort":"low","effortOrigin":"session"},"permissionMode":"manual"}' || fail "porchr spec --json 보기: $("$BIN" spec "$SPC" --json)"
"$BIN" prompt "$SPC" "하나" --wait > /dev/null
OUT="$("$BIN" spec "$SPC" --model sonnet --json)" || fail "porchr spec --model --json: $OUT"
python3 -I -c '
import json, sys
r = json.loads(sys.argv[1])
assert r["delivery"] == "now" and r["reported"] == {"model": "claude-sonnet-5-5", "effort": "low"}, r
assert r["spec"] == {"model": "sonnet", "modelOrigin": "session", "effort": "low", "effortOrigin": "session"}, r' "$OUT" || fail "porchr spec --json은 session.spec.set 결과 그대로: $OUT"
OUT="$("$BIN" spec "$SPC" --effort medium)" || fail "porchr spec 쉬는 세션: $OUT"
[ "$OUT" = "$(printf 'model sonnet (세션 옵션) · effort medium (세션 옵션)\n바로 보냄 · 에이전트가 알린 값 model claude-sonnet-5-5 · effort medium')" ] || fail "porchr spec 바로 보내면 알린 값도: $OUT"
code=0; "$BIN" spec "$SPC" --model no-such-model > /dev/null 2> "$TMP/spec-cli.err" || code=$?
[ "$code" = 1 ] && grep -qF "Model 'no-such-model' not found" "$TMP/spec-cli.err" || fail "에이전트가 거절하면 종료 코드 1과 CLI의 글 그대로: $code $(cat "$TMP/spec-cli.err")"
# porchr mode: 모드 없이 = 다음 모드 (manual → acceptEdits), 모드를 주면 spec 창과 같은 길 (agent_spec 이벤트가 남는다)
n_spec="$(spec_evs "$SPC" | wc -l | tr -d ' ')"
OUT="$("$BIN" mode "$SPC")" || fail "porchr mode 다음 모드: $OUT"
[ "$OUT" = acceptEdits ] || fail "porchr mode는 바뀐 모드를 낸다: $OUT"
[ "$(spec_evs "$SPC" | wc -l | tr -d ' ')" = "$n_spec" ] || fail "다음 모드(Shift+Tab 길)는 agent_spec을 남기지 않는다: $(spec_evs "$SPC")"
OUT="$("$BIN" mode "$SPC" plan)" || fail "porchr mode plan: $OUT"
[ "$OUT" = plan ] || fail "porchr mode plan: $OUT"
same "$(spec_evs "$SPC" | tail -1)" '{"phase":"applied","spec":{"permissionMode":"plan"},"reported":{"permissionMode":"plan"}}' || fail "모드를 주면 spec 창과 같은 길 (agent_spec): $(spec_evs "$SPC" | tail -2)"
[ "$(spec_evs "$SPC" | wc -l | tr -d ' ')" = "$((n_spec + 2))" ] || fail "모드를 주면 agent_spec 둘 (requested·applied): $(spec_evs "$SPC")"
OUT="$("$BIN" mode "$SPC" 2> "$TMP/spec-cli.err")" || fail "porchr mode plan 다음: $OUT"
[ "$OUT" = auto ] && [ ! -s "$TMP/spec-cli.err" ] || fail "plan 다음은 auto (bypass는 차례에 없어 건너뛴 모드도 없다): $OUT / $(cat "$TMP/spec-cli.err")"
"$BIN" mode "$SPC" plan > /dev/null
same "$("$BIN" mode "$SPC" --json)" '{"mode":"auto"}' || fail "porchr mode --json은 session.permission_mode.set 결과 그대로"
same "$("$BIN" mode "$SPC" bypassPermissions --json)" '{"mode":"bypassPermissions"}' || fail "porchr mode bypassPermissions: 이름을 주면 bypass도 (manual로 정한 세션도)"
same "$("$BIN" mode "$SPC" manual --json)" '{"mode":"default"}' || fail "porchr mode 모드 --json은 바꾼 모드의 결과 (CLI가 답한 이름)"
code=0; "$BIN" mode "$SPC" nosuch > /dev/null 2> "$TMP/spec-cli.err" || code=$?
[ "$code" = 1 ] && grep -qF "Invalid permission mode: nosuch" "$TMP/spec-cli.err" || fail "CLI가 거절한 모드는 종료 코드 1과 CLI의 글 그대로: $code $(cat "$TMP/spec-cli.err")"
pass "porchr spec (보기·바꾸기, 바로 보내면 알린 값, 거절은 CLI의 글), porchr mode (모드 없이 다음 모드·건너뛴 모드, 모드를 주면 spec 창과 같은 길)"
# 띄울 때의 권한 모드 (session.list launchPermissionMode): 아직 모드를 정하지 않은 세션은 지금 처음 띄우면 넘길 모드와 출처를 보인다
# (설정 파일 → 처음 실행 답). 처음 실행 답은 setup.set이 바로, 설정 파일은 설정 감시가 다시 읽는다. 띄우면 정한 모드가 되고 이 칸은 없다
SPL="$("$BIN" new --cwd "$SANDBOX/spec-cli")"
launch_mode_of() { rpc session.list '{}' | python3 -I -c 'import json,sys; print(json.dumps(next(i for i in json.load(sys.stdin) if i["sessionId"]==sys.argv[1]).get("launchPermissionMode")))' "$1"; }
[ "$(launch_mode_of "$SPL")" = null ] || fail "설정 값도 답도 없으면 넘기지 않는다: $(launch_mode_of "$SPL")"
OUT="$("$BIN" spec "$SPL")"
[ "$OUT" = "model haiku (설정 파일) · effort 넘기지 않음 · permission 띄울 때 정함" ] || fail "넘길 모드가 없으면 띄울 때 정한다고만: $OUT"
"$BIN" setup --permission-mode auto > /dev/null
same "$(launch_mode_of "$SPL")" '{"mode":"auto","origin":"setup"}' || fail "처음 실행 답을 남기면 바로: $(launch_mode_of "$SPL")"
OUT="$("$BIN" spec "$SPL")"
[ "$OUT" = "model haiku (설정 파일) · effort 넘기지 않음 · permission auto (처음 실행 답, 띄울 때 정함)" ] || fail "porchr spec은 띄울 때의 모드와 출처: $OUT"
printf "$KO"'[claude]\ndefault_model = "haiku"\ndefault_permission_mode = "plan"\n' > "$PORCHR_CONFIG"
wait_for 'same "$(launch_mode_of "$SPL")" '"'"'{"mode":"plan","origin":"config"}'"'" || fail "설정 파일이 답보다 먼저, 바뀌면 설정 감시가 다시 읽는다: $(launch_mode_of "$SPL")"
same "$("$BIN" spec "$SPL" --json)" '{"spec":{"model":"haiku","modelOrigin":"config"},"launchPermissionMode":{"mode":"plan","origin":"config"}}' || fail "porchr spec --json: $("$BIN" spec "$SPL" --json)"
"$BIN" prompt "$SPL" "하나" --wait > /dev/null
tail -1 "$PORCHR_FAKE_ARGV_LOG" | grep -qF -- '"--permission-mode", "plan"' || fail "띄울 때도 그 모드: $(tail -1 "$PORCHR_FAKE_ARGV_LOG")"
[ "$(launch_mode_of "$SPL")" = null ] || fail "띄워 정한 세션은 칸이 없다: $(launch_mode_of "$SPL")"
printf "$KO"'[claude]\ndefault_model = "haiku"\n' > "$PORCHR_CONFIG"
pass "띄울 때의 권한 모드: 아직 정하지 않은 세션은 처음 실행 답·설정 파일로 정할 모드와 출처를 보이고 바뀌면 따라간다 (porchr spec 줄과 --json도)"
# 폴더·세션 종류별 기본값 ([[defaults]]): 칸마다 조건 있는 항목(kind > path) → (sub) 부모 → 조건 없는 값([claude] default_*). main은 띄우기
# 전에도 그 폴더의 값(spec·띄울 때의 모드)을 보이고 처음 띄울 때 넘긴다. sub는 만들 때 정하고, 다른 모드를 주면 거절
D64="$SANDBOX/d64"; mkdir -p "$D64/sub" "$SANDBOX/d64x"
d64_config() {
  printf "$KO"'[claude]\ndefault_model = "haiku"\ndefault_permission_mode = "manual"\n[[defaults]]\nagent = "claude"\npath = "%s"\nmodel = "sonnet"\npermission_mode = "acceptEdits"\n[[defaults]]\nagent = "claude"\nkind = "sub"\nmodel = "opus"\neffort = "low"\n%b' "$D64" "$1" > "$PORCHR_CONFIG"
}
d64_config ""
SDM="$("$BIN" new --cwd "$D64")"
SDX="$("$BIN" new --cwd "$SANDBOX/d64x")"
wait_for 'same "$(spec_of "$SDM")" "{\"model\":\"sonnet\",\"modelOrigin\":\"config\"}"' || fail "띄우기 전에도 그 폴더의 spec: $(spec_of "$SDM")"
same "$(launch_mode_of "$SDM")" '{"mode":"acceptEdits","origin":"config"}' || fail "띄울 때의 모드도 그 폴더의 값: $(launch_mode_of "$SDM")"
same "$(spec_of "$SDX")" '{"model":"haiku","modelOrigin":"config"}' && same "$(launch_mode_of "$SDX")" '{"mode":"manual","origin":"config"}' || fail "폴더 밖은 [claude] default_*: $(spec_of "$SDX") $(launch_mode_of "$SDX")"
SDS="$("$BIN" new --cwd "$D64/sub" --parent "$SDM")"
python3 -I -c 'import json,sys; m=json.load(open(sys.argv[1])); assert (m["model"], m["modelOrigin"], m["effort"], m["effortOrigin"], m["permissionMode"], m["permissionOrigin"]) == ("opus", "config", "low", "config", "acceptEdits", "config"), m' "$SPS/$SDS/session.json" || fail "sub는 만들 때: kind 항목(opus·low) > path 항목, 모드는 path 항목 (부모보다 먼저): $(cat "$SPS/$SDS/session.json")"
"$BIN" new --cwd "$D64/sub" --parent "$SDM" --permission-mode plan > /dev/null 2>&1 && fail "sub에 정해질 모드와 다른 모드를 주면 거절"
"$BIN" prompt "$SDM" "폴더 기본값" --wait > /dev/null
argv_of "$SDM" | grep -qF -- '"--model", "sonnet"' && argv_of "$SDM" | grep -qF -- '"--permission-mode", "acceptEdits"' || fail "처음 띄울 때 그 폴더의 값: $(argv_of "$SDM")"
# 이름 붙인 spec ([[pinned]]): pinned.get은 적은 차례 그대로 (모르는 에이전트도), 바뀌면 모든 연결에 pinned.changed
python3 -I - "$PORCHR_SOCKET" > "$TMP/pinned-notes.jsonl" <<'PY' &
import json, socket, sys
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.settimeout(20)
buf = b""
while True:
    chunk = s.recv(65536)
    if not chunk:
        sys.exit(1)
    buf += chunk
    while b"\n" in buf:
        line, buf = buf.split(b"\n", 1)
        m = json.loads(line)
        if m.get("method") == "pinned.changed":
            print(json.dumps(m["params"], ensure_ascii=False, separators=(",", ":")), flush=True)
            sys.exit(0)
PY
LISTEN=$!
sleep 0.3
same "$(rpc pinned.get '{}')" '{"pinned":[]}' || fail "pinned.get: 적은 것이 없으면 빈 목록: $(rpc pinned.get '{}')"
d64_config '[[pinned]]\nname = "코딩용"\nagent = "claude"\nmodel = "opus"\neffort = "xhigh"\npermission_mode = "auto"\n[[pinned]]\nname = "에셋"\nagent = "sol"\nmodel = "Sol6.2"\n'
PINNED='{"pinned":[{"name":"코딩용","agent":"claude","model":"opus","effort":"xhigh","permissionMode":"auto"},{"name":"에셋","agent":"sol","model":"Sol6.2"}]}'
same "$(rpc pinned.get '{}')" "$PINNED" || fail "pinned.get: $(rpc pinned.get '{}')"
wait "$LISTEN" || fail "[[pinned]]가 바뀌면 pinned.changed: $(cat "$TMP/pinned-notes.jsonl")"
same "$(cat "$TMP/pinned-notes.jsonl")" "$PINNED" || fail "pinned.changed는 pinned.get과 같은 모양: $(cat "$TMP/pinned-notes.jsonl")"
# spec 요청의 일부만 되면 결과의 failed (오류가 아니다): 대화 전 모델은 정했고 권한 모드는 CLI가 거절. 하나도 안 되면 오류. porchr spec은 못 한
# 칸을 표준 에러에 알리고 종료 코드 1. 대화 전에도 이름을 골라 bypass로 바꿀 수 있다 (늘 고를 수 있게 띄운다)
SDP="$("$BIN" new --cwd "$SANDBOX/d64x")"
OUT="$(spec_set "{\"sessionId\":\"$SDP\",\"model\":\"sonnet\",\"permissionMode\":\"nosuch\"}")" || fail "일부만 되면 결과로 답한다: $OUT"
python3 -I -c 'import json,sys; r=json.loads(sys.argv[1]); assert r["failed"]==[{"field":"permission_mode","error":"Invalid permission mode: nosuch"}] and r["spec"]["model"]=="sonnet" and r["delivery"]=="next_launch" and "permissionMode" not in r, r' "$OUT" || fail "failed에 못 한 칸과 CLI의 글, 된 칸은 그대로: $OUT"
spec_set "{\"sessionId\":\"$SDP\",\"permissionMode\":\"nosuch\"}" > /dev/null && fail "하나도 되지 않으면 오류"
code=0; "$BIN" spec "$SDP" --effort low --permission-mode nosuch > "$TMP/spec-part.out" 2> "$TMP/spec-part.err" || code=$?
[ "$code" = 1 ] && grep -qF "permission_mode (Invalid permission mode: nosuch)" "$TMP/spec-part.err" && grep -qF "effort low" "$TMP/spec-part.out" || fail "porchr spec 일부 실패: $code $(cat "$TMP/spec-part.out" "$TMP/spec-part.err")"
SDB="$("$BIN" new --cwd "$SANDBOX/d64x" --permission-mode manual)"
OUT="$(spec_set "{\"sessionId\":\"$SDB\",\"model\":\"opus\",\"permissionMode\":\"bypassPermissions\"}")" || fail "대화 전 spec 창에서 bypass: $OUT"
python3 -I -c 'import json,sys; r=json.loads(sys.argv[1]); assert r["permissionMode"]["mode"]=="bypassPermissions" and "failed" not in r, r' "$OUT" || fail "manual로 정한 세션도 대화 전에 bypass로: $OUT"
printf "$KO"'[claude]\ndefault_model = "haiku"\n' > "$PORCHR_CONFIG"
pass "폴더·세션 종류별 기본값 [[defaults]] (띄우기 전 보이기·처음 띄울 때·sub는 만들 때), [[pinned]]의 pinned.get·pinned.changed, spec 일부 실패는 결과의 failed (porchr spec은 종료 코드 1), 대화 전 bypass"
"$BIN" stop > /dev/null
export PORCHR_SOCKET="$TMP/core.sock" PORCHR_STATE_DIR="$STATE_BEFORE_SPEC" PORCHR_CONFIG="$CONFIG_BEFORE_SPEC"
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl"

# --- 에이전트 상태 (porchr#43: agents.get·agents.check·agents.changed). 코어가 뜰 때 뒤에서 claude --version → claude auth status --json →
#     로그인 상태이면서 목록이 없거나 판이 바뀌었으면 세션 없이 목록을 받는다 (claude -p … --strict-mcp-config --settings {"disableAllHooks":true}를
#     상태 폴더에서 띄우고 initialize만). 같은 판이면 받지 않는다, 로그인 안 됨이면 적고 받지 않는다 (있는 목록은 그대로), 세션의 claude가
#     로그인하지 않고 알린 줄어든 목록도 기억한 목록을 덮지 않는다. agents.check는 로그인을 다시 보고 로그인했으면 뒤에서 받는다. 찾지 못하면
#     found false. 가짜 claude는 확인 실행을 세션 띄우기 기록(ARGV_LOG)이 아니라 PORCHR_FAKE_PROBE_LOG에 남긴다 ---
"$BIN" stop > /dev/null 2>&1 || true
STATE_BEFORE_AG="$PORCHR_STATE_DIR" SOCKET_BEFORE_AG="$PORCHR_SOCKET" CONFIG_BEFORE_AG="$PORCHR_CONFIG"
export PORCHR_SOCKET="$TMP/core-ag.sock" PORCHR_STATE_DIR="$TMP/state-ag" PORCHR_CONFIG="$TMP/config-ag.toml"
export PORCHR_FAKE_PROBE_LOG="$TMP/probe.log" PORCHR_FAKE_LOGGED_OUT_FILE="$TMP/logged-out" PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl"
printf "$KO" > "$PORCHR_CONFIG"
: > "$PORCHR_FAKE_PROBE_LOG"; rm -f "$PORCHR_FAKE_LOGGED_OUT_FILE"
AG_LOG="$PORCHR_STATE_DIR/logs/core.log"
probes() { python3 -I -c '
import json, sys
def kind(a):
    return "version" if a[:1] == ["--version"] else "auth" if a[:2] == ["auth", "status"] else "models" if "--strict-mcp-config" in a else "?"
print(" ".join(kind(json.loads(l)["argv"]) for l in open(sys.argv[1])))' "$PORCHR_FAKE_PROBE_LOG"; }
agent_status() { rpc agents.get '{}' | python3 -I -c 'import json,sys; a={x["agent"]: x for x in json.load(sys.stdin)["agents"]}["claude"]; assert a.pop("displayName") == "Claude Code" and a.pop("permissionModes")[0] == "manual", a; a["models"] = len(a.pop("models", [])); print(json.dumps(a, sort_keys=True))'; }
agent_field() { rpc agents.get '{}' | python3 -I -c 'import json,sys; print({x["agent"]: x for x in json.load(sys.stdin)["agents"]}["claude"].get(sys.argv[1]))' "$1"; }
models_file() { python3 -I -c 'import json,sys; c=json.load(open(sys.argv[1]))["agents"]["claude"]; print(c.get("login"), c.get("version"), len(c.get("models") or []))' "$PORCHR_STATE_DIR/models.json" 2>/dev/null; }
model_evs() { "$BIN" events "$1" | python3 -I -c 'import json,sys; [print(len(e["payload"]["models"]), e["payload"].get("login")) for e in map(json.loads, sys.stdin) if e["kind"]=="available_models"]'; }
touch "$PORCHR_FAKE_ARGV_LOG"
N_ARGV="$(wc -l < "$PORCHR_FAKE_ARGV_LOG" | tr -d ' ')"
SAG="$("$BIN" new --cwd "$SANDBOX")"
wait_for '[ "$(probes)" = "version auth models" ]' || fail "코어가 뜨면 판·로그인을 보고, 목록이 없으니 세션 없이 받는다: $(probes)"
wait_for '[ "$(models_file)" = "True 2.1.999 13" ]' || fail "models.json에 로그인·판·목록: $(models_file)"
same "$(agent_status)" '{"agent": "claude", "command": "'"$PORCHR_CLAUDE_BIN"'", "found": true, "login": true, "loginChecked": true, "models": 13, "version": "2.1.999"}' || fail "agents.get: $(agent_status)"
python3 -I - "$PORCHR_FAKE_PROBE_LOG" "$PORCHR_STATE_DIR" <<'PY' || fail "확인 실행의 인자·폴더·환경: $(cat "$PORCHR_FAKE_PROBE_LOG")"
import json, os, sys
rows = [json.loads(l) for l in open(sys.argv[1])]
state = os.path.realpath(sys.argv[2])
assert [r["argv"] for r in rows] == [["--version"], ["auth", "status", "--json"],
    ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--strict-mcp-config", "--settings", '{"disableAllHooks":true}']], rows
assert all(os.path.realpath(r["dir"]) == state for r in rows), "실행 폴더는 상태 폴더"
assert all(r["leaked"] == [] for r in rows), "세션의 claude와 같은 환경 규칙"
PY
[ "$(wc -l < "$PORCHR_FAKE_ARGV_LOG" | tr -d ' ')" = "$N_ARGV" ] || fail "확인 실행은 세션을 띄운 것이 아니다"
wait_for '[ "$(model_evs "$SAG")" = "13 None" ]' || fail "코어가 뜨자마자 만든 세션도 받은 목록을 받는다: $(model_evs "$SAG")"
grep -q "세션 없이 모델 목록을 받는다: .*--strict-mcp-config --settings '{\"disableAllHooks\":true}' (폴더 $PORCHR_STATE_DIR" "$AG_LOG" || fail "띄운 인자와 폴더를 코어 기록에: $(grep 모델 "$AG_LOG")"
grep -q "모델 목록을 받았다: 로그인 true, 모델 13개" "$AG_LOG" || fail "결과(로그인·모델 수)를 코어 기록에"
grep -q "auth status --json: 종료 0, loggedIn true, apiProvider firstParty → 로그인 true" "$AG_LOG" || fail "auth status는 읽는 칸만 기록에: $(grep "auth status" "$AG_LOG")"
grep -q "fake@example.com" "$AG_LOG" && fail "auth status 원문(이메일)을 기록에 남기지 않는다"
pass "코어가 뜨면 뒤에서 판·로그인을 보고 목록이 없으니 세션 없이 받는다 (인자·상태 폴더·환경 규칙, 기록은 읽는 칸만), agents.get, 코어가 뜨자마자 만든 세션에도 목록"
"$BIN" stop > /dev/null
"$BIN" ls > /dev/null
wait_for 'grep -q "기억한 모델 목록 그대로 (판 2.1.999)" "$AG_LOG"' || fail "다시 뜬 코어는 같은 판이면 목록을 받지 않는다: $(probes)"
[ "$(probes)" = "version auth models version auth" ] || fail "같은 판이면 claude를 목록 받기로 띄우지 않는다: $(probes)"
"$BIN" stop > /dev/null
export PORCHR_FAKE_VERSION=2.1.1000 PORCHR_FAKE_EXTRA_MODEL=claude-new-1
"$BIN" ls > /dev/null
wait_for '[ "$(models_file)" = "True 2.1.1000 14" ]' || fail "판이 바뀌면 다시 받는다: $(models_file) $(probes)"
grep -q "CLI 판이 바뀌어 (2.1.999 → 2.1.1000)" "$AG_LOG" || fail "다시 받는 까닭을 기록에"
[ "$(model_evs "$SAG")" = "13 None" ] || fail "손대지 않은 옛 세션의 기록에는 쓰지 않는다: $(model_evs "$SAG")"
pass "다시 뜬 코어: 같은 판이면 목록을 받지 않고, 판이 바뀌면 다시 받는다 (손대지 않은 옛 세션에는 내지 않는다)"
"$BIN" stop > /dev/null
touch "$PORCHR_FAKE_LOGGED_OUT_FILE"; export PORCHR_FAKE_VERSION=2.1.1001
"$BIN" ls > /dev/null
wait_for '[ "$(agent_field login)" = False ]' || fail "로그인 안 됨: $(agent_status)"
wait_for 'grep -q "로그인하지 않았다. 모델 목록은 받지 않는다" "$AG_LOG"' || fail "로그인 안 됨을 기록에"
[ "$(probes)" = "version auth models version auth version auth models version auth" ] || fail "로그인 안 됨이면 판이 바뀌어도 띄우지 않는다: $(probes)"
[ "$(models_file)" = "False 2.1.1000 14" ] || fail "로그인만 false, 목록·판은 그대로: $(models_file)"
"$BIN" prompt "$SAG" "로그아웃 질문" --wait > /dev/null
[ "$(model_evs "$SAG" | tail -1)" = "5 False" ] || fail "세션의 claude가 로그인하지 않고 알린 목록은 그 세션 이벤트에 그대로: $(model_evs "$SAG")"
[ "$(models_file)" = "False 2.1.1000 14" ] || fail "줄어든 목록은 기억한 목록을 덮지 않는다: $(models_file)"
S2="$("$BIN" new --cwd "$SANDBOX")"
[ "$(model_evs "$S2")" = "14 None" ] || fail "새 세션에는 기억한 목록: $(model_evs "$S2")"
same "$(rpc agents.check '{"agent":"claude"}' | python3 -I -c 'import json,sys; a=json.load(sys.stdin); a["models"]=len(a["models"]); print(json.dumps(a))')" '{"models":14,"agent":"claude","command":"'"$PORCHR_CLAUDE_BIN"'","found":true,"version":"2.1.1001","login":false,"loginChecked":true,"displayName":"Claude Code","permissionModes":["manual","acceptEdits","plan","bypassPermissions","auto"]}' || fail "agents.check: 아직 로그인 안 됨"
python3 -I - "$PORCHR_SOCKET" > "$TMP/agents-changed.log" <<'PY' &
import json, socket, sys, time
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.settimeout(0.2)
print("ready", flush=True)
buf, end = b"", time.time() + 10
while time.time() < end:
    try:
        chunk = s.recv(65536)
    except socket.timeout:
        continue
    if not chunk:
        break
    buf += chunk
    while b"\n" in buf:
        line, buf = buf.split(b"\n", 1)
        m = json.loads(line)
        if m.get("method") == "agents.changed":
            print(json.dumps(m["params"], sort_keys=True), flush=True)
PY
AG_LISTEN=$!
wait_for 'grep -q ready "$TMP/agents-changed.log"' || fail "알림 듣기"
rm -f "$PORCHR_FAKE_LOGGED_OUT_FILE"
[ "$(rpc agents.check '{"agent":"claude"}' | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["login"])')" = True ] || fail "agents.check는 다시 본 로그인을 돌려준다"
wait_for '[ "$(models_file)" = "True 2.1.1001 14" ]' || fail "로그인했으면 뒤에서 목록을 받는다: $(models_file) $(probes)"
wait_for 'grep -q "\"login\": true" "$TMP/agents-changed.log"' || fail "agents.changed로 알린다: $(cat "$TMP/agents-changed.log")"
kill "$AG_LISTEN" 2>/dev/null || true
wait "$AG_LISTEN" 2>/dev/null || true
code=0; rpc agents.check '{"agent":"nope"}' > /dev/null || code=$?
[ "$code" = 1 ] || fail "모르는 에이전트는 오류"
# porchr login이 성공하면 코어가 떠 있을 때 로그인을 다시 보게 한다 (가짜 claude의 auth login은 성공하면 로그아웃 표시를 지운다)
touch "$PORCHR_FAKE_LOGGED_OUT_FILE"
[ "$(rpc agents.check '{"agent":"claude"}' | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["login"])')" = False ] || fail "다시 로그아웃"
N_PROBES="$(wc -l < "$PORCHR_FAKE_PROBE_LOG" | tr -d ' ')"
code=0; printf 'ok\n' | PORCHR_FAKE_ARGV_LOG="$TMP/argv-login-ag.log" "$BIN" login > /dev/null 2> "$TMP/login-ag.err" || code=$?
[ "$code" = 0 ] || fail "porchr login ($code): $(cat "$TMP/login-ag.err")"
grep -q "코어에 알렸다: 로그인을 다시 봤다 (로그인됨)" "$TMP/login-ag.err" || fail "로그인이 성공하면 코어에 알리고 다시 본 로그인을 한 줄: $(cat "$TMP/login-ag.err")"
[ "$(agent_field login)" = True ] || fail "porchr login 뒤 코어의 로그인: $(agent_status)"
wait_for '[ "$(probes | tr " " "\n" | tail -n +$((N_PROBES + 1)) | tr "\n" " ")" = "auth models " ]' || fail "porchr login 뒤 코어가 auth status를 보고 목록을 받는다: $(probes)"
pass "로그인 안 됨: 목록을 받지 않고 기억한 목록은 그대로 (세션의 줄어든 목록도), agents.check가 로그인을 다시 보고 로그인했으면 뒤에서 받는다, agents.changed, porchr login이 성공하면 코어가 다시 본다"
"$BIN" stop > /dev/null
PORCHR_CLAUDE_BIN="$TMP/no-such-claude" "$BIN" ls > /dev/null
wait_for '[ "$(agent_field found)" = False ]' || fail "claude를 찾지 못하면 found false: $(agent_status)"
[ "$(agent_field command)" = "$TMP/no-such-claude" ] || fail "command는 코어가 띄우는 이름 그대로: $(agent_status)"
[ "$(agent_field login)" = True ] || fail "로그인은 지난 값 그대로"
[ "$(agent_field loginChecked)" = None ] || fail "이 코어가 본 로그인이 아니다 (loginChecked 없음): $(agent_status)"
code=0; "$BIN" prompt "$S2" "찾지 못함 질문" > /dev/null 2> "$TMP/ag-prompt.err" || code=$?
[ "$code" != 0 ] || fail "claude를 찾지 못하면 질문은 오류"
NOT_FOUND="Claude Code($TMP/no-such-claude)를 찾지 못했다. 설치했는지, 코어의 PATH에 있는지 확인"
grep -qF "$NOT_FOUND" "$TMP/ag-prompt.err" || fail "띄우지 못한 까닭이 찾지 못함이면 모델 창 안내와 같은 글: $(cat "$TMP/ag-prompt.err")"
"$BIN" events "$S2" | grep -qF "$NOT_FOUND" || fail "세션에도 같은 글 (error 이벤트)"
pass "claude를 찾지 못하면 found false (command는 띄우는 이름 그대로), 세션을 띄우지 못한 글도 찾지 못함과 할 일"
"$BIN" stop > /dev/null
unset PORCHR_FAKE_VERSION PORCHR_FAKE_EXTRA_MODEL PORCHR_FAKE_PROBE_LOG PORCHR_FAKE_LOGGED_OUT_FILE
export PORCHR_SOCKET="$SOCKET_BEFORE_AG" PORCHR_STATE_DIR="$STATE_BEFORE_AG" PORCHR_CONFIG="$CONFIG_BEFORE_AG"

# --- 코어 수명 (porchr#58·#59): porchr-ui가 띄운 코어(`porchr daemon --started-by porchr-ui`)에서 마지막 porchr-ui 연결이 닫히면
#     [core] on_ui_quit대로: drain(기본) 하던 일(답을 기다리지 않는 도는 턴)을 마치면 꺼진다 / 그사이 porchr-ui가 붙으면 그만 / keep 남긴다 /
#     stop은 porchr-ui가 core.shutdown을 부르기 전에 끊기면 drain처럼. 사용자가 띄운 코어는 그대로. 답을 기다리는 턴은 기다리지 않는다.
#     core.on_ui_quit(부른 연결 기준), porchr status. 일하는 동안 macOS 잠자기를 막는다 (pmset -g assertions, 끄면 막지 않는다) ---
"$BIN" stop > /dev/null 2>&1 || true
STATE_BEFORE_LC="$PORCHR_STATE_DIR" SOCKET_BEFORE_LC="$PORCHR_SOCKET" CONFIG_BEFORE_LC="$PORCHR_CONFIG" FIXTURE_BEFORE_LC="$PORCHR_FAKE_FIXTURE"
export PORCHR_SOCKET="$TMP/core-lc.sock" PORCHR_STATE_DIR="$TMP/state-lc" PORCHR_CONFIG="$TMP/config-lc.toml"
export PORCHR_FAKE_SCRIPT_DIR="$TMP/lc-scripts" PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl"
mkdir -p "$PORCHR_FAKE_SCRIPT_DIR" "$TMP/lc-work"
printf "$KO" > "$PORCHR_CONFIG"
export PORCHR_TEST_AWAKE_LINGER_MS=500  # 할 일이 없어진 뒤 더 막는 시간 (진짜는 30초)
printf '{"sleep": 3, "reply": "느린 턴 끝"}' > "$PORCHR_FAKE_SCRIPT_DIR/lc-work.0.json"
LC_LOG="$TMP/lc-daemon.out"  # 직접 띄운 데몬은 기록을 표준 출력·에러에
# porchr-ui 흉내: 붙어 core.hello(porchr-ui)를 하고 core.on_ui_quit을 물어 찍은 뒤 끝날 때까지 붙어 있다 (끝내면 연결이 닫힌다)
cat > "$TMP/fake_ui.py" <<'PY'
import json, socket, sys, time
s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1])
f = s.makefile("rwb")
def call(i, m, p):
    f.write((json.dumps({"jsonrpc": "2.0", "id": i, "method": m, "params": p}) + "\n").encode()); f.flush()
    while True:
        r = json.loads(f.readline())
        if r.get("id") == i:
            return r
call(1, "core.hello", {"client": "porchr-ui", "version": "0", "protocol": 2})
print(json.dumps(call(2, "core.on_ui_quit", {}).get("result"), sort_keys=True), flush=True)
while True:
    time.sleep(1)
PY
ui_up() { python3 -I "$TMP/fake_ui.py" "$PORCHR_SOCKET" > "$TMP/ui-$1.out" 2>&1 & echo $!; }
# 실패해도 흉내 porchr-ui·직접 띄운 코어가 남지 않게 (흉내는 이 시험 폴더의 fake_ui.py만)
trap 'pkill -f "$TMP/fake_ui.py" 2>/dev/null || true; cleanup' EXIT
ui_seen() { wait_for "[ -s \"$TMP/ui-$1.out\" ]"; }
ui_q() { python3 -I -c 'import json,sys; r=json.load(open(sys.argv[1])); print(*[r[k] for k in sys.argv[2:]])' "$TMP/ui-$1.out" "${@:2}"; }
lc_daemon() { "$BIN" daemon "$@" >> "$TMP/lc-daemon.out" 2>&1 & LC_PID=$!; wait_for '[ -S "$PORCHR_SOCKET" ]' || fail "코어가 뜨지 않았다: $(tail -3 "$TMP/lc-daemon.out")"; }
alive() { kill -0 "$LC_PID" 2>/dev/null; }
gone_within() { for _ in $(seq $(( $1 * 10 ))); do alive || return 0; sleep 0.1; done; return 1; }
q() { rpc core.on_ui_quit '{}' | python3 -I -c 'import json,sys; r=json.load(sys.stdin); print(*[r[k] for k in sys.argv[1:]])' "$@"; }
# 코어가 쥔 잠자기 막기: awake_as <이름> (둘 다: idle sleep, 전원을 연결했을 때 듣는 PreventSystemSleep)
awake_as() { local a; a="$(pmset -g assertions | grep -F "pid $LC_PID(" | grep -F "\"porchr: $1\"" || true)"; grep -q ' PreventUserIdleSystemSleep ' <<<"$a" && grep -q ' PreventSystemSleep ' <<<"$a"; }
awake_listed() { awake_as "an agent turn is running"; }
awake_bg() { awake_as "a background task is running"; }
awake_none() { ! grep -qF "pid $LC_PID(" <<<"$(pmset -g assertions)"; }
lclog() { grep -c "$1" "$LC_LOG" || true; }

# drain: 도는 턴을 마치고 꺼진다. 그동안 잠자기를 막는다
lc_daemon --started-by porchr-ui
U1="$(ui_up 1)"; ui_seen 1 || fail "porchr-ui 흉내가 붙지 않았다"
[ "$(ui_q 1 action startedByUi uiClients draining)" = "drain True 1 False" ] || fail "마지막 porchr-ui가 물으면 drain: $(cat "$TMP/ui-1.out")"
[ "$(q action startedByUi uiClients)" = "drain True 1" ] || fail "porchr-ui가 아닌 연결은 마지막 porchr-ui가 닫힐 때 할 일: $(rpc core.on_ui_quit '{}')"
U2="$(ui_up 2)"; ui_seen 2 || fail "둘째 porchr-ui"
[ "$(ui_q 2 action uiClients)" = "none 2" ] || fail "다른 porchr-ui가 붙어 있으면 none: $(cat "$TMP/ui-2.out")"
kill "$U2"; wait "$U2" 2>/dev/null || true
wait_for '[ "$(q uiClients)" = 1 ]' || fail "닫힌 porchr-ui는 세지 않는다"
grep -q "porchr-ui가 띄운 코어 (붙은 porchr-ui 1개, 마지막이 닫히면: drain" <<<"$("$BIN" status)" || fail "porchr status의 수명 줄: $("$BIN" status)"
grep -q '"startedByUi":true' <<<"$("$BIN" status --json)" || fail "status --json startedByUi"
LS1="$("$BIN" new --cwd "$TMP/lc-work")"
"$BIN" prompt "$LS1" "느린 질문" --wait > "$TMP/lc-turn1.txt" 2>&1 &
LP=$!
wait_state "$LS1" running || fail "느린 턴이 돌아야 한다"
wait_for 'awake_listed' || fail "턴이 도는 동안 잠자기를 막는다: $(pmset -g assertions | grep -i porchr)"
[ "$(q turns waiting busy)" = "1 0 True" ] || fail "도는 턴 하나, busy: $(rpc core.on_ui_quit '{}')"
kill "$U1"; wait "$U1" 2>/dev/null || true
wait_for '[ "$(lclog "마지막 porchr-ui가 닫혔다: 하던 일을 마치면 코어를 끈다 (도는 턴 1개")" = 1 ]' || fail "drain 시작 기록: $(tail -5 "$LC_LOG")"
alive || fail "도는 턴이 있으면 꺼지지 않는다"
[ "$(q draining)" = True ] || fail "drain 중"
grep -q "하던 일을 마치면 코어가 꺼진다" <<<"$("$BIN" status)" || fail "porchr status의 drain 줄: $("$BIN" status)"
wait "$LP" || fail "느린 턴이 끝나야 한다: $(cat "$TMP/lc-turn1.txt")"
grep -q "느린 턴 끝" "$TMP/lc-turn1.txt" || fail "턴은 끝까지 돌았다: $(cat "$TMP/lc-turn1.txt")"
gone_within 6 || fail "하던 일이 끝나면 코어가 스스로 꺼진다"
[ "$(lclog "하던 일이 끝났다: 코어를 끈다")" = 1 ] || fail "drain 끝 기록: $(tail -5 "$LC_LOG")"
[ -S "$PORCHR_SOCKET" ] && fail "꺼진 코어는 소켓을 지운다"
grep -qF "pid $LC_PID(" <<<"$(pmset -g assertions)" && fail "꺼진 코어의 잠자기 막기가 남았다"
pass "drain: 마지막 porchr-ui가 닫혀도 도는 턴을 마치고 스스로 꺼진다, 다른 porchr-ui가 붙어 있으면 none, core.on_ui_quit·porchr status, 턴이 도는 동안 잠자기를 막는다"

# 그사이 porchr-ui가 다시 붙으면 drain을 그만둔다. 턴이 끝나면 잠자기 막기를 놓는다
lc_daemon --started-by porchr-ui
U1="$(ui_up 3)"; ui_seen 3 || fail "porchr-ui 흉내"
"$BIN" prompt "$LS1" "또 느린 질문" --wait > "$TMP/lc-turn2.txt" 2>&1 &
LP=$!
wait_state "$LS1" running || fail "느린 턴"
kill "$U1"; wait "$U1" 2>/dev/null || true
wait_for '[ "$(q draining)" = True ]' || fail "drain 시작"
U2="$(ui_up 4)"; ui_seen 4 || fail "다시 붙기"
[ "$(ui_q 4 draining action)" = "False drain" ] || fail "다시 붙으면 drain을 그만둔다: $(cat "$TMP/ui-4.out")"
wait "$LP" || fail "턴이 끝나야 한다"
wait_for 'awake_none' || fail "턴이 끝나면 잠자기 막기를 놓는다"
sleep 3
alive || fail "drain을 그만둔 코어는 남는다"
[ "$(lclog "porchr-ui가 다시 붙었다: 코어를 끄지 않는다")" -ge 1 ] || fail "그만둔 기록"
kill "$U2"; wait "$U2" 2>/dev/null || true
gone_within 6 || fail "하던 일이 없으면 마지막 porchr-ui가 닫힌 뒤 곧 꺼진다"
pass "drain 중 porchr-ui가 다시 붙으면 그만두고, 다시 닫히면 하던 일이 없어 곧 꺼진다, 턴이 끝나면 잠자기 막기를 놓는다"

# 답을 기다리는 턴은 기다리지 않는다 (코어가 꺼지며 멈춘다)
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/permission_stdio.jsonl"
rm -f "$PORCHR_FAKE_SCRIPT_DIR/lc-work.0.json"
lc_daemon --started-by porchr-ui
U1="$(ui_up 5)"; ui_seen 5 || fail "porchr-ui 흉내"
LS2="$("$BIN" new --cwd "$TMP/lc-work")"
"$BIN" prompt "$LS2" "target.txt를 allowed로 바꿔줘" --wait > "$TMP/lc-perm.txt" 2>&1 &
LP=$!
wait_state "$LS2" awaiting_permission || fail "권한 요청을 기다려야 한다"
[ "$(q turns waiting busy)" = "1 1 False" ] || fail "답을 기다리는 턴은 busy가 아니다: $(rpc core.on_ui_quit '{}')"
wait_for 'awake_listed' || fail "답을 기다리는 턴도 잠자기를 막는다"
kill "$U1"; wait "$U1" 2>/dev/null || true
gone_within 6 || fail "답을 기다리는 턴만 남으면 꺼진다"
wait "$LP" 2>/dev/null || true
grep -q "답을 기다리던 턴 1개는 같이 멈춘다" "$LC_LOG" || fail "멈춘 턴 수 기록: $(tail -3 "$LC_LOG")"
pass "drain은 사용자의 답을 기다리는 턴을 기다리지 않는다 (잠자기 막기는 그 턴에도)"

# 백그라운드 작업이 남으면 drain은 기다린다. 잠자기도 막는다: 마지막 턴이 끝난 뒤 [core] background_awake_hours(기본 3시간)까지. 작업이
# 끝나면 꺼진다
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/background_tasks.jsonl"
lc_daemon --started-by porchr-ui
U1="$(ui_up 9)"; ui_seen 9 || fail "porchr-ui 흉내"
LS3="$("$BIN" new --cwd "$TMP/lc-work")"
"$BIN" prompt "$LS3" "빌드는 백그라운드로 돌리고, 서브에이전트에게 diff 검토를 맡겨줘" --wait > /dev/null
wait_state "$LS3" idle || fail "첫 턴이 끝난다"
[ "$(q turns background busy)" = "0 2 True" ] || fail "턴이 끝나도 남은 백그라운드 작업은 busy: $(rpc core.on_ui_quit '{}')"
wait_for 'awake_bg' || fail "턴이 끝나도 백그라운드 작업이 남으면 잠자기를 막는다: $(pmset -g assertions | grep -i porchr)"
awake_listed && fail "턴은 끝났다: 턴 때문이라고 하지 않는다"
wait_for '[ "$(lclog "백그라운드 작업 2개가 남아 잠자기를 계속 막는다")" = 1 ]' || fail "백그라운드 작업 때문에 막는다는 기록: $(tail -5 "$LC_LOG")"
printf "${KO}[core]\nbackground_awake_hours = 0\n" > "$PORCHR_CONFIG"
wait_for 'awake_none' || fail "background_awake_hours = 0이면 턴이 도는 동안만 막는다: $(pmset -g assertions | grep -i porchr)"
printf "${KO}[core]\nbackground_awake_hours = \"unlimited\"\n" > "$PORCHR_CONFIG"
wait_for 'awake_bg' || fail "\"unlimited\"면 상한 없이 막는다"
printf "${KO}[core]\nbackground_awake_hours = 0.0005\n" > "$PORCHR_CONFIG"
wait_for 'awake_none' || fail "마지막 턴이 끝난 뒤 그 시간이 지나면 놓는다"
[ "$(q background)" = 2 ] && alive || fail "놓아도 작업과 코어는 그대로다"
wait_for '[ "$(lclog "백그라운드 작업 2개가 남았지만 잠자기 막기를 놓았다")" = 2 ]' || fail "작업이 남은 채 놓았다는 기록 (0, 상한): $(tail -5 "$LC_LOG")"
printf "$KO" > "$PORCHR_CONFIG"
wait_for 'awake_bg' || fail "기본(3시간)으로 돌아오면 다시 막는다"
kill "$U1"; wait "$U1" 2>/dev/null || true
wait_for '[ "$(q draining)" = True ]' || fail "drain 시작"
sleep 3
alive || fail "백그라운드 작업이 남으면 꺼지지 않는다"
"$BIN" prompt "$LS3" "끝났어?" --wait > /dev/null || fail "drain 중에도 CLI로 질문한다"
gone_within 6 || fail "작업이 끝나면 꺼진다"
awake_none || fail "꺼진 코어의 잠자기 막기가 남았다"
pass "drain은 백그라운드 작업이 끝날 때까지 기다린다, 그동안 잠자기도 막는다 (background_awake_hours: 기본·0·unlimited·지난 상한)"

# main이 사용자의 답을 기다리는 sub를 session_wait로 기다리면 그 main도 답을 기다리는 턴이다: drain이 끝난다
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/permission_stdio.jsonl"
mkdir -p "$TMP/lc-orch/sub"
printf '{"calls":[{"name":"session_spawn","arguments":{"message":"sub야 target.txt를 allowed로 바꿔줘","cwd":"sub"}},{"name":"session_wait","arguments":{"session_ids":["$spawned"]}}],"reply":"main 끝"}' > "$PORCHR_FAKE_SCRIPT_DIR/lc-orch.0.json"
lc_daemon --started-by porchr-ui
U1="$(ui_up 10)"; ui_seen 10 || fail "porchr-ui 흉내"
LM="$("$BIN" new --cwd "$TMP/lc-orch")"
"$BIN" prompt "$LM" "sub에게 맡기고 기다려" > /dev/null 2>&1 &
LP=$!
sub_of() { rpc session.list '{}' | python3 -I -c 'import json,sys; print(" ".join(i["sessionId"] for i in json.load(sys.stdin) if i.get("parentSessionId")==sys.argv[1]))' "$1"; }
wait_for '[ -n "$(sub_of "$LM")" ]' || fail "main이 sub를 띄운다"
LSUB="$(sub_of "$LM")"
wait_state "$LSUB" awaiting_permission || fail "sub가 권한을 기다린다"
wait_state "$LM" running || fail "main은 session_wait로 기다린다"
wait_for '[ "$(q turns waiting busy)" = "2 2 False" ]' || fail "답을 기다리는 sub만 기다리는 main도 답을 기다리는 턴: $(rpc core.on_ui_quit '{}')"
kill "$U1"; wait "$U1" 2>/dev/null || true
# 끄기는 session_wait 도구 호출 중인 main의 claude를 닫는 데 몇 초 더 걸린다 (입력을 닫고 기다렸다 끝낸다)
gone_within 12 || fail "답을 기다리는 sub를 기다리는 main만 남으면 꺼진다"
wait "$LP" 2>/dev/null || true
rm -f "$PORCHR_FAKE_SCRIPT_DIR/lc-orch.0.json"
pass "main이 답을 기다리는 sub를 session_wait로 기다리면 drain은 그 main도 기다리지 않는다"

# drain으로 꺼지는 사이(에이전트를 닫는 중) 다시 띄우면 새 코어가 앞 코어가 놓을 때까지 기다렸다 뜬다
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl" PORCHR_FAKE_EXIT_DELAY=4
lc_daemon --started-by porchr-ui
U1="$(ui_up 11)"; ui_seen 11 || fail "porchr-ui 흉내"
"$BIN" prompt "$LS1" "닫기 늦은 claude" --wait > /dev/null || fail "턴"
kill "$U1"; wait "$U1" 2>/dev/null || true
OLD_PID="$LC_PID"
wait_for '! rpc core.on_ui_quit "{}" > /dev/null 2>&1' || fail "drain이 소켓을 닫는다"
kill -0 "$OLD_PID" 2>/dev/null || fail "앞 코어는 아직 claude를 닫는 중이어야 한다 (PORCHR_FAKE_EXIT_DELAY)"
LSO="$("$BIN" ls 2>&1)" || fail "끄는 중인 코어 뒤에 CLI가 띄운 코어로 붙는다: $LSO"
grep -q "$LS1" <<<"$LSO" || fail "새 코어의 목록: $LSO"
kill -0 "$OLD_PID" 2>/dev/null && fail "새 코어가 붙을 때는 앞 코어가 끝났다"
grep -q "앞 코어가 아직 끄는 중이다" "$PORCHR_STATE_DIR/logs/core.log" || fail "새 코어가 기다린 기록: $(tail -3 "$PORCHR_STATE_DIR/logs/core.log")"
unset PORCHR_FAKE_EXIT_DELAY
"$BIN" stop > /dev/null
pass "drain으로 꺼지는 사이 다시 띄우면 새 코어가 앞 코어가 놓을 때까지 기다렸다 뜬다"

# keep: 남긴다. stop: core.shutdown 없이 끊기면 drain처럼. 잠자기 막기를 끄면 막지 않는다
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl"
printf "${KO}[core]\non_ui_quit = \"keep\"\nprevent_idle_sleep = false\n" > "$PORCHR_CONFIG"
printf '{"sleep": 2, "reply": "느린 턴 끝"}' > "$PORCHR_FAKE_SCRIPT_DIR/lc-work.0.json"
lc_daemon --started-by porchr-ui
U1="$(ui_up 6)"; ui_seen 6 || fail "porchr-ui 흉내"
[ "$(ui_q 6 action)" = keep ] || fail "keep: $(cat "$TMP/ui-6.out")"
"$BIN" prompt "$LS1" "느린 질문 셋" --wait > /dev/null 2>&1 &
LP=$!
wait_state "$LS1" running || fail "느린 턴"
sleep 1.5
awake_none || fail "prevent_idle_sleep = false면 막지 않는다"
wait "$LP" || true
kill "$U1"; wait "$U1" 2>/dev/null || true
wait_for '[ "$(lclog "코어를 남긴다")" = 1 ]' || fail "keep 기록"
sleep 3
alive || fail "keep이면 코어가 남는다"
printf "${KO}[core]\non_ui_quit = \"stop\"\n" > "$PORCHR_CONFIG"
U1="$(ui_up 7)"; ui_seen 7 || fail "porchr-ui 흉내"
[ "$(ui_q 7 action)" = stop ] || fail "stop: $(cat "$TMP/ui-7.out")"
kill "$U1"; wait "$U1" 2>/dev/null || true
gone_within 6 || fail "stop인데 core.shutdown 없이 끊기면 drain처럼 (하던 일이 없으니 곧 꺼진다)"
pass "keep이면 코어를 남긴다, stop인데 porchr-ui가 끄기 전에 끊기면 drain처럼, prevent_idle_sleep = false면 잠자기를 막지 않는다"

# 사용자가 띄운 코어(--started-by 없이, CLI가 띄운 코어도)는 porchr-ui가 닫혀도 그대로
printf "$KO" > "$PORCHR_CONFIG"
lc_daemon
U1="$(ui_up 8)"; ui_seen 8 || fail "porchr-ui 흉내"
[ "$(ui_q 8 action startedByUi)" = "none False" ] || fail "사용자가 띄운 코어: $(cat "$TMP/ui-8.out")"
kill "$U1"; wait "$U1" 2>/dev/null || true
sleep 3
alive || fail "사용자가 띄운 코어는 남는다"
grep -q "porchr-ui가 띄운 코어" <<<"$("$BIN" status)" && fail "사용자가 띄운 코어에는 수명 줄이 없다"
"$BIN" stop > /dev/null
gone_within 6 || fail "porchr stop"
pass "사용자가 띄운 코어는 porchr-ui가 닫혀도 그대로 (core.on_ui_quit none, startedByUi false)"

# porchr-ui가 띄웠는데 porchr-ui가 끝내 붙지 않은 코어(띄운 porchr-ui가 먼저 끝났다)는 마지막 porchr-ui가 닫힌 것처럼 한다
PORCHR_TEST_NO_UI_WAIT_MS=1500 lc_daemon --started-by porchr-ui
gone_within 8 || fail "porchr-ui가 붙지 않은 porchr-ui의 코어는 스스로 꺼진다"
grep -q "porchr-ui가 띄운 코어인데 1초 안에 porchr-ui가 붙지 않았다" "$LC_LOG" || fail "붙지 않은 기록: $(tail -3 "$LC_LOG")"
# 같은 상태 폴더를 다른 소켓으로 띄우면 앞 코어를 기다리지 않고 바로 그만둔다 (그 코어가 끄는 중인 이 소켓의 코어가 아니다)
lc_daemon
T0=$SECONDS
code=0; PORCHR_SOCKET="$TMP/core-lc2.sock" "$BIN" daemon > "$TMP/lc-other.out" 2>&1 || code=$?
[ "$code" = 1 ] && [ $((SECONDS - T0)) -le 3 ] || fail "다른 소켓의 둘째 코어는 바로 그만둔다 ($code, $((SECONDS - T0))초): $(cat "$TMP/lc-other.out")"
grep -q "다른 코어가 이미 돌고 있다" "$TMP/lc-other.out" || fail "그만둔 까닭: $(cat "$TMP/lc-other.out")"
[ -S "$TMP/core-lc2.sock" ] && fail "다른 소켓에 코어가 뜨지 않는다"
"$BIN" stop > /dev/null
gone_within 6 || fail "porchr stop"
pass "porchr-ui가 끝내 붙지 않은 porchr-ui의 코어는 스스로 꺼진다, 같은 상태 폴더를 다른 소켓으로 띄우면 기다리지 않고 그만둔다"
rm -rf "$PORCHR_FAKE_SCRIPT_DIR"
unset PORCHR_FAKE_SCRIPT_DIR PORCHR_TEST_AWAKE_LINGER_MS
trap cleanup EXIT
export PORCHR_SOCKET="$SOCKET_BEFORE_LC" PORCHR_STATE_DIR="$STATE_BEFORE_LC" PORCHR_CONFIG="$CONFIG_BEFORE_LC" PORCHR_FAKE_FIXTURE="$FIXTURE_BEFORE_LC"

# --- 휴지통 (porchr#60): porchr trash 목록(지운 때 최근 것부터·크기·이름·부모)과 전체 크기, 코어를 켠 채 되살리기(목록·기록·검색·이어 가기,
#     부모가 없으면 main으로), 같은 세션 id가 목록에 있으면 되살리지 않는다, 앞부분으로 찾기·여럿이면 오류, 비우기(하나·전부), 쪽지 없는 옛 항목 ---
"$BIN" stop > /dev/null 2>&1 || true
STATE_BEFORE_TR="$PORCHR_STATE_DIR" SOCKET_BEFORE_TR="$PORCHR_SOCKET" CONFIG_BEFORE_TR="$PORCHR_CONFIG"
export PORCHR_SOCKET="$TMP/core-tr.sock" PORCHR_STATE_DIR="$TMP/state-tr" PORCHR_CONFIG="$TMP/config-tr.toml"
printf "$KO" > "$PORCHR_CONFIG"
mkdir -p "$TMP/tr-work"
TRASH="$PORCHR_STATE_DIR/trash"
TM="$("$BIN" new --cwd "$TMP/tr-work")"
TS="$("$BIN" new --cwd "$TMP/tr-work" --parent "$TM")"
TO="$("$BIN" new --cwd "$TMP/tr-work")"
"$BIN" prompt "$TM" "휴지통시험말 하나" --wait > /dev/null
"$BIN" rename "$TM" 휴지통 main > /dev/null
"$BIN" rm "$TO" > /dev/null
sleep 0.05
"$BIN" rm "$TM" > /dev/null
[ -d "$TRASH/$TM" ] && [ -d "$TRASH/$TS" ] && [ -d "$TRASH/$TO" ] || fail "지운 세션은 휴지통에: $(ls "$TRASH")"
grep -q "$TM" <<<"$("$BIN" ls)" && fail "지운 세션은 목록에 없다"
grep -q "${TM:0:8}" <<<"$("$BIN" search 휴지통시험말 2>&1)" && fail "지운 세션은 찾지 않는다"
TL="$("$BIN" trash)"
python3 -I - "$("$BIN" trash --json)" "$TM" "$TS" "$TO" <<'PY' || fail "porchr trash --json: $TL"
import json, sys
r, m, s, o = json.loads(sys.argv[1]), *sys.argv[2:]
e = {x["entry"]: x for x in r["entries"]}
assert set(e) == {m, s, o}, e
assert e[m]["title"] == "휴지통 main" and e[m]["cwd"].endswith("/tr-work") and e[m]["agent"] == "claude", e[m]
assert e[s]["parentSessionId"] == m and e[m]["bytes"] > 0, e[s]
assert all(x["deletedTs"] > 0 for x in e.values()), e
order = [x["entry"] for x in r["entries"]]
assert order.index(o) == 2, order  # 먼저 지운 것이 뒤
assert r["totalBytes"] == sum(x["bytes"] for x in e.values()), r
PY
grep -q "^$TM  ..-.. ..:..  .*/tr-work  \"휴지통 main\"$" <<<"$TL" || fail "porchr trash 한 줄: $TL"
grep -q "^$TS  .* 부모=${TM:0:8}" <<<"$TL" || fail "sub는 부모: $TL"
grep -q "^휴지통: 3개, .* ($TRASH)$" <<<"$TL" || fail "전체 줄: $TL"
pass "porchr trash: 지운 때 최근 것부터, 크기·이름·폴더·부모, 전체 크기 (--json은 trash.list 그대로)"

# 코어를 켠 채 되살리기: sub 먼저 되살리면 부모가 없어 main으로, main은 목록·기록·검색·이어 가기
TR="$("$BIN" trash restore "${TS:0:8}")"
[ "$TR" = "되살림: $TS (부모 ${TM:0:8}가 목록에 없어 main으로)" ] || fail "부모가 없는 sub를 되살리면 main으로: $TR"
TR="$("$BIN" trash restore "$TM")"; [ "$TR" = "되살림: $TM" ] || fail "되살림: $TR"
LS="$("$BIN" ls)"
grep "$TM" <<<"$LS" | grep -q '"휴지통 main"$' || fail "되살린 세션이 목록에 이름과 함께: $LS"
grep "$TS" <<<"$LS" | grep -q "부모=" && fail "먼저 되살린 sub는 main이다: $LS"
[ -d "$PORCHR_STATE_DIR/sessions/$TM" ] && [ ! -e "$PORCHR_STATE_DIR/sessions/$TM/deleted.json" ] && [ ! -e "$TRASH/$TM" ] || fail "세션 폴더가 sessions/로, 쪽지는 지운다"
grep -q "휴지통시험말" <<<"$("$BIN" events "$TM" --text)" || fail "되살린 세션의 기록"
wait_for 'grep -q "^..-.. ..:..  ${TM:0:8}:" <<<"$("$BIN" search 휴지통시험말 2>&1)"' || fail "되살린 세션을 찾는다: $("$BIN" search 휴지통시험말 2>&1)"
"$BIN" prompt "$TM" "다시 왔어" --wait > "$TMP/tr-again.txt" || fail "되살린 세션에 질문: $(cat "$TMP/tr-again.txt")"
code=0; "$BIN" trash restore "$TM" > /dev/null 2> "$TMP/tr-err.txt" || code=$?
[ "$code" = 1 ] && grep -q "휴지통에 그런 항목이 없다: $TM" "$TMP/tr-err.txt" || fail "이미 되살린 항목: $(cat "$TMP/tr-err.txt")"
"$BIN" stop > /dev/null
grep "$TM" <<<"$("$BIN" ls)" | grep -q exited || fail "되살린 세션은 다음 코어에도 있다"
pass "코어를 켠 채 되살리기: 목록·기록·검색·이어 가기, 부모가 없으면 main으로, 다음 코어에도 남는다"

# 같은 세션 id가 목록에 있으면 되살리지 않는다, 앞부분이 여럿이면 오류, 쪽지 없는 옛 항목, 비우기
cp -R "$TRASH/$TO" "$TRASH/$TO-1"
"$BIN" trash restore "$TO" > /dev/null || fail "되살리기"
code=0; "$BIN" trash restore "$TO-1" > /dev/null 2> "$TMP/tr-err.txt" || code=$?
[ "$code" = 1 ] && grep -q "세션 ${TO}가 이미 있다" "$TMP/tr-err.txt" || fail "같은 세션 id: $(cat "$TMP/tr-err.txt")"
[ -d "$TRASH/$TO-1" ] || fail "되살리지 않은 항목은 그대로"
mkdir -p "$TRASH/oldentry-abc"; printf 'x%.0s' $(seq 100) > "$TRASH/oldentry-abc/raw.jsonl"
cp -R "$TRASH/oldentry-abc" "$TRASH/oldentry-abd"
grep -q "^oldentry-abc  ??-?? ??:??     100 B  ?$" <<<"$("$BIN" trash)" || fail "쪽지·기록 없는 옛 항목: $("$BIN" trash)"
code=0; "$BIN" trash empty oldentry > /dev/null 2> "$TMP/tr-err.txt" || code=$?
[ "$code" = 1 ] && grep -q "oldentry로 시작하는 휴지통 항목이 여럿이다" "$TMP/tr-err.txt" || fail "앞부분이 여럿: $(cat "$TMP/tr-err.txt")"
"$BIN" trash empty > /dev/null 2>&1 && fail "항목도 --all도 없으면 비우지 않는다"
[ "$("$BIN" trash empty oldentry-abd)" = "휴지통에서 지움: 1개, 100 B" ] || fail "하나 비우기"
[ ! -e "$TRASH/oldentry-abd" ] && [ -d "$TRASH/oldentry-abc" ] || fail "그 항목만"
grep -q "^휴지통에서 지움: 2개, " <<<"$("$BIN" trash empty --all)" || fail "전부 비우기"
[ "$("$BIN" trash)" = "휴지통이 비었다 ($TRASH)" ] || fail "빈 휴지통: $("$BIN" trash)"
pass "같은 세션 id가 목록에 있으면 되살리지 않는다, 앞부분이 여럿이면 오류, 쪽지 없는 옛 항목, 비우기 (하나·--all, 둘 다 없으면 오류)"
"$BIN" stop > /dev/null
export PORCHR_SOCKET="$SOCKET_BEFORE_TR" PORCHR_STATE_DIR="$STATE_BEFORE_TR" PORCHR_CONFIG="$CONFIG_BEFORE_TR"

# --- 보낸 글보다 먼저 끝난 스스로 연 턴 (porchr#80, Claude Code 2.1.335 녹화 resume_stopped_task.jsonl): 백그라운드 작업 중에 닫은
# 세션을 이어 띄우고 보낸 글. claude는 그 글보다 먼저 멈춘 작업 알림을 처리하고 빈 result(origin task-notification, num_turns 0)를 낸
# 뒤에야 그 글을 되돌리고 답한다. 그 빈 끝은 보낸 글의 턴 끝이 아니다: porchr prompt --wait는 답을 받고 돌아오고, 턴 끝은 하나, 세션 목록의
# 턴은 사용자가 연 턴의 끝, 멈춘 작업 알림은 그대로 보인다
unset PORCHR_FAKE_SCRIPT_DIR PORCHR_FAKE_PEER PORCHR_FAKE_LIMIT PORCHR_FAKE_MCP_CALLS
export PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/resume_stopped_task.jsonl"
mkdir -p "$TMP/stopped-task"
ST="$("$BIN" new --cwd "$TMP/stopped-task")"
"$BIN" prompt "$ST" "Run exactly this with the Bash tool: cd sub && pwd . Then reply with only the printed path." --wait > "$TMP/st-wait.txt" \
  || fail "보낸 글: $(cat "$TMP/st-wait.txt")"
grep -q "^/work/sandbox/sub" "$TMP/st-wait.txt" || fail "porchr prompt --wait는 그 글의 답을 받고 돌아온다: $(cat "$TMP/st-wait.txt")"
[ "$(turns_of "$ST")" = 1 ] || fail "턴 끝은 하나: $(events_kinds "$ST")"
python3 -I - "$(events_kinds "$ST")" <<'PY' || fail "멈춘 작업 알림이 보이고 그 뒤에 답과 턴 끝: $(events_kinds "$ST")"
import sys
k = sys.argv[1].split()
assert "agent_output" in k and "agent_message_chunk" in k, k
assert k.index("agent_output") < k.index("agent_message_chunk") < k.index("turn_ended"), k
PY
"$BIN" events "$ST" | grep '"kind":"agent_output"' | grep -q "didn't finish before the previous session ended" || fail "알림 글 그대로"
[ "$(turn_of "$ST")" = "user - end_turn" ] || fail "세션 목록의 턴은 사용자가 연 턴의 끝: $(turn_of "$ST")"
"$BIN" stop > /dev/null
pass "보낸 글보다 먼저 끝난 스스로 연 턴(멈춘 작업 알림의 빈 result)은 그 글의 턴 끝이 아니다: prompt --wait는 답까지, 턴 끝 하나, 알림은 보인다"

E2E_PASSED=1
echo "PASS"
