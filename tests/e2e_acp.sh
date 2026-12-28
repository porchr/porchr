#!/bin/bash
# 가짜 ACP 에이전트(tests/fake_acp.py)로 코어를 끝까지 돌려 본다. 사용량이 들지 않는다. e2e_fake.sh와 서로 기대지 않는다 (같이 돌려도 된다).
# 확인: 대화 id는 에이전트가 준다(세션을 가르지 않는다), 글·생각·도구·토큰, 허락 묻기와 답, 멈추기(기다리는 허락도), 이어 가기(resume·load, 되풀이한
#       지난 대화는 다시 보이지 않는다), 권한 모드를 지키지 못하면 질문을 보내지 않는다, 모델·effort, 비밀 값 가리기, 못 하는 청의 답, 로그인 안 됨,
#       도중에 끝남, 그림, porchr MCP 서버, fork를 못 하는 에이전트, 환경 변수
# 실행: bash tests/e2e_acp.sh   (먼저 cargo build. 다른 바이너리로 돌리려면 PORCHR_BIN=…)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${PORCHR_BIN:-$ROOT/target/debug/porchr}"
. "$ROOT/tests/test_tmp.sh"
TMP="$(test_tmp_new porchr-acp "$BIN")"
SANDBOX="$TMP/sandbox"; mkdir -p "$SANDBOX" "$TMP/home"
export PORCHR_SOCKET="$TMP/core.sock" PORCHR_STATE_DIR="$TMP/state" PORCHR_DATA_DIR="$TMP/data" PORCHR_CONFIG="$TMP/config.toml"
export HOME="$TMP/home" CLAUDE_CONFIG_DIR="$TMP/home/.claude"
# 코어가 뜰 때의 claude 확인이 사용자의 claude를 띄우지 않게
export PORCHR_CLAUDE_BIN="$ROOT/tests/fake_claude.py" PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl"
# 코어가 뜰 때의 확인이 사용자의 grok·agy를 띄우지 않게 (e2e_grok.sh·e2e_antigravity.sh가 본다)
export PORCHR_GROK_BIN=/no-such-dir/grok PORCHR_ANTIGRAVITY_BIN=/no-such-dir/agy PORCHR_CODEX_BIN=/no-such-dir/codex
export PORCHR_TEST_ACP_BIN="$ROOT/tests/fake_acp.py" FAKE_ACP_DIR="$TMP/acp"
export CLAUDECODE=1 HERDR_PANE_ID=fake ORCA_PANE_KEY=fake TMUX=/tmp/fake,1,0 TMUX_PANE=%9 FAKE_ACP_API_KEY=fake-key
mkdir -p "$FAKE_ACP_DIR"
printf 'lang = "ko"\n' > "$PORCHR_CONFIG"

pass() { echo "  ok  $*"; }
fail() {
  echo "FAIL: $*"
  echo "--- core.log (끝 20줄)"; tail -20 "$TMP/state/logs/core.log" 2>/dev/null || true
  exit 1
}
cleanup() { "$BIN" stop >/dev/null 2>&1 || true; test_tmp_done "$TMP" "${E2E_PASSED:-}"; }
trap cleanup EXIT

new() { "$BIN" new --cwd "$SANDBOX" --agent acp-test "$@"; }
# 되비춘 질문 줄은 뺀다: 답을 찾는 grep이 질문에 걸린다
ask() { "$BIN" prompt "$1" "$2" --wait | sed '/^> /d'; }
# 세션의 이벤트를 파이썬으로 본다: 이벤트 목록 E, 종류로 고르기 k(…), 이어 붙인 글 said(…)
see() {
  "$BIN" events "$1" > "$TMP/see.jsonl"
  python3 -I - "$TMP/see.jsonl" "$2" <<'PY'
import json, sys
E = [json.loads(l) for l in open(sys.argv[1])]
k = lambda *names: [e["payload"] for e in E if e["kind"] in names]
said = lambda kind="agent_message_chunk": "".join(p["content"].get("text", "") for p in k(kind))
exec(sys.argv[2])
PY
}
# 가짜 에이전트가 받은 요청 (R: 종류마다의 목록)
got() {
  python3 -I - "$FAKE_ACP_DIR/requests.jsonl" "$1" <<'PY'
import json, sys
L = [json.loads(l) for l in open(sys.argv[1])]
r = lambda kind: [x["v"] for x in L if x["kind"] == kind]
exec(sys.argv[2])
PY
}
wait_state() {
  for _ in $(seq 1 100); do
    LS="$("$BIN" ls)"; grep "$1" <<<"$LS" | grep -q " $2 " && return 0
    sleep 0.05
  done
  return 1
}
meta() { python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1])).get(sys.argv[2]) or "")' "$TMP/state/sessions/$1/session.json" "$2"; }

echo "임시 폴더: $TMP"
# ── 첫 턴: 대화 id는 에이전트가 준다
S="$(new)" || fail "acp-test 세션을 만든다"
ask "$S" "say 안녕하세요" > "$TMP/t1.txt" || fail "첫 턴"
grep -q "안녕하세요" "$TMP/t1.txt" || fail "답이 흘러나온다: $(cat "$TMP/t1.txt")"
TALK="$(meta "$S" agentSessionId)"; [[ "$TALK" == talk-* ]] || fail "에이전트가 준 대화 id를 적는다: $TALK"
ask "$S" "recall" > "$TMP/t2.txt"; grep -q "say 안녕하세요" "$TMP/t2.txt" || fail "둘째 턴이 같은 대화를 잇는다: $(cat "$TMP/t2.txt")"
[ "$("$BIN" ls | grep -c acp-test)" = 1 ] || fail "세션을 가르지 않는다: $("$BIN" ls)"
see "$S" '
assert not k("session_cleared"), "가르지 않는다"
m = [p.get("messageId") for p in k("agent_message_chunk")]
assert m[0] and m[0] == m[1] and m[2] != m[0], ("한 메시지의 조각은 id가 같고 턴이 바뀌면 다르다", m)
assert said("agent_thought_chunk") == "생각 중", said("agent_thought_chunk")
assert len(k("user_message_chunk")) == 2, k("user_message_chunk")
t = k("turn_ended"); assert [x["stopReason"] for x in t] == ["end_turn"] * 2, t
tok = t[0]["tokens"]["models"][0]; assert (tok["model"], tok["inputTokens"], tok["outputTokens"], tok["cacheReadTokens"]) == ("fake-large", 100, 20, 10), tok
assert k("usage_update")[0]["size"] == 1000
assert k("available_commands_update")[-1]["availableCommands"][0]["name"] == "compact"
assert [x["value"] for x in k("available_models")[-1]["models"]] == ["fake-large", "fake-small"], k("available_models")
st = {}
for x in k("session_state"): st.update(x)
assert st["model"] == "fake-large" and st["agentVersion"] == "7.8.9" and st["effort"]["level"] == "high", st
' || fail "첫 두 턴의 이벤트"
got '
assert len(r("start")) == 1 and r("start")[0]["leaked"] == [], r("start")
i = r("initialize")[0]; assert i["protocolVersion"] == 1 and i["clientInfo"]["name"] == "porchr" and i["clientCapabilities"]["terminal"] is False, i
n = r("session/new")[0]; s = n["mcpServers"]; assert [x["name"] for x in s] == ["porchr"] and s[0]["args"][0] == "mcp" and s[0]["env"] == [], s
' || fail "띄울 때 보낸 것"
grep "$S" <<<"$("$BIN" ls)" | grep -q '"가짜 제목"$' || fail "에이전트가 알린 제목이 자동 이름이 된다: $("$BIN" ls)"
pass "에이전트가 준 대화 id로 두 턴, 글·생각·토큰·모델·명령·제목, porchr MCP 서버, 막은 환경 변수"

# ── 비밀 값: 에이전트가 알림에 실은 MCP 환경 변수·머리줄 값은 원본에도 이벤트에도 남지 않는다. 이름은 남고 가린 것이 보인다
grep -rq -e 'sk-비밀' -e 's3cr3t-token' "$TMP/state/sessions/$S" && fail "비밀 값이 세션 폴더에 남았다"
grep -q 'TICKETS_API_KEY' "$TMP/state/sessions/$S/raw.jsonl" || fail "이름은 남는다"
grep -q 'masked by porchr' "$TMP/state/sessions/$S/raw.jsonl" || fail "가린 것이 보인다"
pass "MCP 비밀 값은 가려서 남긴다"

# ── 허락 묻기
"$BIN" prompt "$S" "tool" --wait > "$TMP/p1.txt" & P=$!
wait_state "$S" awaiting_permission || fail "허락을 기다린다"
"$BIN" allow "$S" > /dev/null || fail "allow"; wait "$P"
grep -q "했다" "$TMP/p1.txt" || fail "허용한 뒤 이어 간다: $(cat "$TMP/p1.txt")"
"$BIN" prompt "$S" "tool" --wait > "$TMP/p2.txt" & P=$!
wait_state "$S" awaiting_permission || fail "허락을 기다린다 (둘째)"
"$BIN" deny "$S" --message "안 돼" > /dev/null || fail "deny"; wait "$P"
grep -q "하지 않았다" "$TMP/p2.txt" || fail "거절: $(cat "$TMP/p2.txt")"
got 'a = [x["result"]["outcome"] for x in r("permission_answer")]; assert a == [{"outcome": "selected", "optionId": "yes"}, {"outcome": "selected", "optionId": "no"}], a' || fail "보낸 답"
pass "허락 묻기 → 허용·거절"

# ── 멈추기: 흐르는 턴, 허락을 기다리는 턴 (기다리던 허락에는 cancelled로 답한다)
"$BIN" prompt "$S" "slow" --wait > "$TMP/c1.txt" & P=$!
wait_state "$S" running || fail "도는 중"; sleep 0.3
"$BIN" cancel "$S" > /dev/null; wait "$P"; grep -q "\[턴 끝\] cancelled" "$TMP/c1.txt" || fail "멈춘 턴: $(tail -3 "$TMP/c1.txt")"
"$BIN" prompt "$S" "hold" --wait > "$TMP/c2.txt" & P=$!
wait_state "$S" awaiting_permission || fail "허락을 기다린다 (셋째)"
"$BIN" cancel "$S" > /dev/null; wait "$P"; grep -q "\[턴 끝\] cancelled" "$TMP/c2.txt" || fail "허락을 기다리다 멈춘 턴: $(tail -3 "$TMP/c2.txt")"
got 'a = r("permission_answer")[-1]["result"]["outcome"]; assert a == {"outcome": "cancelled"}, a' || fail "기다리던 허락의 답"
ask "$S" "say 다시" | grep -c "다시" > /dev/null || fail "멈춘 뒤 다음 턴"
got 'assert len(r("start")) == 1, "같은 프로세스"' || fail "멈춘 뒤에도 같은 프로세스"
pass "멈추기: 흐르는 턴, 허락을 기다리는 턴, 그 뒤 다음 턴"

# ── 턴이 끝난 뒤 온 허락 (백그라운드 도구): 답할 때까지 기다리고, 답한 뒤 세션이 쉬는 상태로 돌아온다
ask "$S" "later" > /dev/null
wait_state "$S" awaiting_permission || fail "턴 밖의 허락"
sleep 2
"$BIN" allow "$S" > /dev/null || fail "1.5초가 지나도 답할 수 있다"
wait_state "$S" idle || fail "답한 뒤 쉰다: $("$BIN" ls)"
got 'a = r("permission_answer")[-1]["result"]["outcome"]; assert a == {"outcome": "selected", "optionId": "yes"}, a' || fail "턴 밖의 허락의 답"
pass "턴이 끝난 뒤 온 허락"

# ── 못 하는 청, 오류로 끝난 턴
ask "$S" "read" | grep -c "오류 -32601" > /dev/null || fail "못 하는 청에는 오류로 답한다"
see "$S" 'u = [p for p in k("agent_output") if p["kind"] == "unsupported_request"]; assert u and u[0]["source"] == "fs/read_text_file" and u[0]["_meta"]["porchr"]["reply"], u' || fail "못 하는 청이 보인다"
ask "$S" "fail" > /dev/null || true
see "$S" 't = k("turn_ended")[-1]; assert t["stopReason"] == "error" and t["isError"] and "모델이 답하지 않았다" in t["errors"][0], t' || fail "오류로 끝난 턴"
pass "못 하는 청의 답, 오류로 끝난 턴"

# ── 그림
python3 -I -c 'import base64,sys; open(sys.argv[1],"wb").write(base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="))' "$TMP/one.png"
"$BIN" prompt "$S" "say 봐" --image "$TMP/one.png" --wait | grep -c "그림 image/png" > /dev/null || fail "그림을 보낸다"
pass "질문에 붙인 그림"

# ── 모델·effort: 도는 세션에서 바꾸기, 모르는 모델은 거절
"$BIN" spec "$S" --model fake-small --effort low > /dev/null || fail "spec 바꾸기"
got 'a = [(x["configId"], x["value"]) for x in r("session/set_config_option")]; assert a == [("model", "fake-small"), ("reasoning", "low")], a' || fail "보낸 spec"
"$BIN" spec "$S" --model 없는모델 > "$TMP/spec.txt" 2>&1 && fail "모르는 모델은 거절한다"
grep -q "Unknown value" "$TMP/spec.txt" || fail "에이전트의 거절 글 그대로: $(cat "$TMP/spec.txt")"
"$BIN" mode "$S" bypass > /dev/null || fail "권한 모드 바꾸기"
ask "$S" "tool" | grep -c "했다" > /dev/null || fail "바꾼 모드로 돈다"
pass "도는 세션의 모델·effort·권한 모드"

# ── 코어를 다시 띄운 뒤: 같은 대화를 잇는다. resume이 없으면 load로, 되풀이한 지난 대화는 이벤트가 되지 않는다
BEFORE="$("$BIN" events "$S" | grep -c '"kind":"agent_message_chunk"')"
"$BIN" stop > /dev/null
ask "$S" "recall" > "$TMP/r1.txt"; grep -q "say 안녕하세요" "$TMP/r1.txt" || fail "resume으로 잇는다: $(cat "$TMP/r1.txt")"
got 'x = r("session/resume"); assert len(x) == 1 and x[0]["sessionId"].startswith("talk-") and not r("session/load"), x' || fail "session/resume"
got 'a = [(x["configId"], x["value"]) for x in r("session/set_config_option")][-2:]; assert a == [("model", "fake-small"), ("reasoning", "low")], a' || fail "이어 갈 때도 세션의 spec"
"$BIN" stop > /dev/null; touch "$FAKE_ACP_DIR/no-resume"
ask "$S" "recall" > "$TMP/r2.txt"; grep -q "say 안녕하세요" "$TMP/r2.txt" || fail "load로 잇는다: $(cat "$TMP/r2.txt")"
got 'assert len(r("session/load")) == 1' || fail "session/load"
[ "$("$BIN" events "$S" | grep -c '"kind":"agent_message_chunk"')" = "$((BEFORE + 2))" ] || fail "되풀이한 지난 대화가 이벤트로 남았다"
"$BIN" events "$S" | grep -c '지난 답' > /dev/null && fail "지난 답이 다시 보인다"
[ "$(meta "$S" agentSessionId)" = "$TALK" ] || fail "대화 id는 그대로"
rm "$FAKE_ACP_DIR/no-resume"
pass "이어 가기: resume, load(되풀이는 버린다)"

# ── 도중에 끝난 프로세스: 그 턴이 끝나고, 다음 질문이 다시 띄워 잇는다
ask "$S" "die" > /dev/null || true
see "$S" 't = k("turn_ended")[-1]; assert t["stopReason"] == "process_exited", t
assert any(p["kind"] == "stderr" and p["text"] == "끝난다" for p in k("agent_output")), "표준 에러"' || fail "도중에 끝남"
ask "$S" "recall" | grep -c "say 안녕하세요" > /dev/null || fail "끝난 뒤 다시 잇는다"
pass "도중에 끝난 프로세스, 다시 잇기"

# ── 권한 모드: 고른 모드를 첫 질문 앞에 건다. 걸지 못하면 질문을 보내지 않는다
# 에이전트 자기 설정이 묻지 않는 모드여도 porchr에서 고른 manual이 이긴다
"$BIN" stop > /dev/null; touch "$FAKE_ACP_DIR/starts-yolo"
M="$(new --permission-mode manual)"
"$BIN" prompt "$M" "tool" --wait > /dev/null & P=$!
wait_state "$M" awaiting_permission || fail "manual이면 묻는다"
"$BIN" allow "$M" > /dev/null; wait "$P"
got 'assert r("session/set_mode")[-1]["modeId"] == "ask", r("session/set_mode")' || fail "manual은 ask로"
"$BIN" stop > /dev/null; touch "$FAKE_ACP_DIR/no-modes"
N="$(new --permission-mode manual)"; ask "$N" "say 새면안된다" > "$TMP/m.txt" 2>&1 || true
got 'assert not any("새면안된다" in json.dumps(x, ensure_ascii=False) for x in r("session/prompt")), "모드를 걸지 못했는데 질문을 보냈다"' || fail "권한 모드를 지키지 못하면 보내지 않는다"
see "$N" 't = k("turn_ended")[-1]; assert t["isError"] and k("error"), (t, k("error"))' || fail "까닭이 보인다"
rm "$FAKE_ACP_DIR/no-modes"
# 모드 바꾸기를 거절해도 같다. 그 뒤에 다시 띄울 때 에이전트 자기 설정(묻지 않음)이 아니라 고른 manual로 돈다
touch "$FAKE_ACP_DIR/refuse-mode"
ask "$N" "say 새면안된다" > "$TMP/m2.txt" 2>&1 || true
got 'assert not any("새면안된다" in json.dumps(x, ensure_ascii=False) for x in r("session/prompt")), "거절했는데 질문을 보냈다"' || fail "모드를 거절하면 보내지 않는다"
see "$N" 'assert any("Mode is locked" in p["message"] for p in k("error")), k("error")' || fail "거절 글 그대로"
rm "$FAKE_ACP_DIR/refuse-mode"
"$BIN" prompt "$N" "tool" --wait > "$TMP/m3.txt" & P=$!
wait_state "$N" awaiting_permission || fail "실패한 뒤 다시 띄워도 manual이면 묻는다: $("$BIN" ls)"
"$BIN" allow "$N" > /dev/null; wait "$P"
grep -q "했다" "$TMP/m3.txt" || fail "고친 뒤에는 돈다: $(cat "$TMP/m3.txt")"
"$BIN" new --cwd "$SANDBOX" --agent acp-test --permission-mode acceptEdits > "$TMP/bad-mode.txt" 2>&1 && fail "모르는 모드는 만들 때 거절한다"
grep -q "acceptEdits" "$TMP/bad-mode.txt" && grep -q "manual, auto, bypass" "$TMP/bad-mode.txt" || fail "고를 수 있는 모드를 알린다: $(cat "$TMP/bad-mode.txt")"
pass "권한 모드: 첫 질문 앞에 걸고, 걸지 못하면 보내지 않는다"

# ── 로그인 안 됨: 까닭이 보이고, 로그인한 뒤 같은 세션이 새 대화로 돈다. 판이 다른 에이전트도 같다
touch "$FAKE_ACP_DIR/logged-out"
L="$(new)"; ask "$L" "say 하나" > /dev/null 2>&1 || true
see "$L" 'assert any("Authentication required" in p["message"] for p in k("error")), k("error")
assert k("turn_ended")[-1]["isError"]' || fail "로그인 안 됨"
rm "$FAKE_ACP_DIR/logged-out"
ask "$L" "say 둘" | grep -c "둘" > /dev/null || fail "로그인한 뒤 같은 세션"
[[ "$(meta "$L" agentSessionId)" == talk-* ]] || fail "그때 대화 id를 받는다"
touch "$FAKE_ACP_DIR/protocol-2"
V="$(new)"; ask "$V" "say 하나" > /dev/null 2>&1 || true
see "$V" 'assert k("error") and k("turn_ended")[-1]["isError"], k("error")' || fail "모르는 프로토콜 판"
rm "$FAKE_ACP_DIR/protocol-2"
# 실행 파일이 진짜 에이전트를 자식으로 띄우는 껍데기이고, 그 에이전트가 표준 입력이 닫혀도 끝나지 않는다: 그래도 그 턴이 끝난다
"$BIN" stop > /dev/null
printf '#!/bin/bash\n"%s/tests/fake_acp.py" "$@"\nexit $?\n' "$ROOT" > "$TMP/wrapper"; chmod +x "$TMP/wrapper"
touch "$FAKE_ACP_DIR/logged-out" "$FAKE_ACP_DIR/ignore-eof"
W="$(PORCHR_TEST_ACP_BIN="$TMP/wrapper" new)"
"$BIN" prompt "$W" "say 하나" --wait > /dev/null 2>&1 & P=$!
for _ in $(seq 1 100); do kill -0 "$P" 2>/dev/null || break; sleep 0.1; done
kill -0 "$P" 2>/dev/null && fail "껍데기만 끝나고 턴이 끝나지 않는다: $("$BIN" ls)"
AGENT="$(got 'print([x["pid"] for x in L if x["kind"] == "start"][-1])')"
kill -0 "$AGENT" 2>/dev/null && fail "진짜 에이전트(pid $AGENT)가 남았다"
rm "$FAKE_ACP_DIR/logged-out" "$FAKE_ACP_DIR/ignore-eof"; "$BIN" stop > /dev/null
pass "로그인 안 됨·모르는 프로토콜 판: 까닭이 보이고, 고친 뒤 같은 세션이 돈다"

# ── fork: 못 하는 에이전트는 만들 때 거절한다 (첫 질문에서야 실패하는 세션을 만들지 않는다)
"$BIN" fork "$S" > "$TMP/fork.txt" 2>&1 && fail "fork를 못 하는 에이전트: $(cat "$TMP/fork.txt")"
grep -q "acp-test" "$TMP/fork.txt" || fail "fork 거절 글: $(cat "$TMP/fork.txt")"
pass "fork를 못 하는 에이전트"

# ── 에이전트마다의 설정: [claude]의 값은 다른 에이전트에 가지 않는다
"$BIN" stop > /dev/null
printf 'lang = "ko"\n[claude]\ndefault_permission_mode = "plan"\ndefault_model = "sonnet"\npass_env = ["FAKE_ACP_API_KEY"]\n' > "$PORCHR_CONFIG"
C="$(new)"; ask "$C" "say 하나" > /dev/null || fail "[claude] 설정이 있어도 돈다"
got 'pid = [x["pid"] for x in L if x["kind"] == "start"][-1]; mine = [x["kind"] for x in L if x["pid"] == pid]
assert "session/prompt" in mine and "session/set_mode" not in mine and "session/set_config_option" not in mine, mine
assert r("start")[-1]["leaked"] == [], r("start")[-1]' || fail "[claude] 값과 pass_env가 새지 않는다"
see "$C" 'l = k("agent_launch")[-1]; assert "FAKE_ACP_API_KEY" in l["envRemoved"] and not l.get("envPassed"), l' || fail "뺀 이름이 남는다"
pass "[claude] 설정은 claude에만"

E2E_PASSED=1
echo "모두 통과"
