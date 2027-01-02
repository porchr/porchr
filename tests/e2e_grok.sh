#!/bin/bash
# 가짜 Grok(tests/fake_grok.py)으로 코어를 끝까지 돌려 본다. 사용량이 들지 않는다. 다른 e2e와 서로 기대지 않는다 (같이 돌려도 된다).
# 확인: 넘기는 인자·환경 변수, 고른 권한 모드가 Grok과 Claude Code의 설정을 이긴다 (못 이기면 보내지 않는다), 도는 세션에서 모드 바꾸기,
#       (에이전트를 섞어 띄우기와 거절하며 쓴 말은 e2e_mixed.sh)
#       /always-approve를 보내지 않는다, 하위 에이전트의 글, 그 턴의 토큰·비용·맥락, 로그인, 기본 에이전트, 에이전트마다의 설정과 처음 실행 답
# 실행: bash tests/e2e_grok.sh   (먼저 cargo build. 다른 바이너리로 돌리려면 PORCHR_BIN=…)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${PORCHR_BIN:-$ROOT/target/debug/porchr}"
. "$ROOT/tests/test_tmp.sh"
TMP="$(test_tmp_new porchr-grok "$BIN")"
SANDBOX="$TMP/sandbox"; mkdir -p "$SANDBOX" "$TMP/home/.claude" "$TMP/home/.grok"
export PORCHR_SOCKET="$TMP/core.sock" PORCHR_STATE_DIR="$TMP/state" PORCHR_DATA_DIR="$TMP/data" PORCHR_CONFIG="$TMP/config.toml"
export HOME="$TMP/home" CLAUDE_CONFIG_DIR="$TMP/home/.claude"
export PORCHR_CLAUDE_BIN="$ROOT/tests/fake_claude.py" PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl"
export PORCHR_GROK_BIN="$ROOT/tests/fake_grok.py" FAKE_GROK_DIR="$TMP/grok" PORCHR_ANTIGRAVITY_BIN=/no-such-dir/agy
unset GROK_HOME GROK_AUTO_PERMISSION_MODE PORCHR_TEST_ACP_BIN
export XAI_API_KEY=fake-key GROK_SESSION_ID=outer CLAUDECODE=1 HERDR_PANE_ID=fake ORCA_PANE_KEY=fake TMUX=/tmp/fake,1,0 TMUX_PANE=%9
mkdir -p "$FAKE_GROK_DIR"
printf 'lang = "ko"\n' > "$PORCHR_CONFIG"

pass() { echo "  ok  $*"; }
fail() {
  echo "FAIL: $*"
  echo "--- core.log (끝 20줄)"; tail -20 "$TMP/state/logs/core.log" 2>/dev/null || true
  exit 1
}
cleanup() { "$BIN" stop >/dev/null 2>&1 || true; test_tmp_done "$TMP" "${E2E_PASSED:-}"; }
trap cleanup EXIT

new() { "$BIN" new --cwd "$SANDBOX" --agent grok "$@"; }
ask() { "$BIN" prompt "$1" "$2" --wait; }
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
# 가짜 Grok이 받은 것 (r: 종류마다의 목록, talk: 대화를 연 실행만 (코어의 확인 실행은 빼고))
got() {
  python3 -I - "$FAKE_GROK_DIR/requests.jsonl" "$1" <<'PY'
import json, sys
L = [json.loads(l) for l in open(sys.argv[1])]
r = lambda kind: [x["v"] for x in L if x["kind"] == kind]
opened = {x["pid"] for x in L if x["kind"] in ("session/new", "session/resume")}
talk = [x["v"] for x in L if x["kind"] == "start" and x["pid"] in opened]
prompts = ["".join(b.get("text", "") for b in p["prompt"]) for p in r("session/prompt")]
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
claude_mode() { printf '{"permissions":{"defaultMode":"%s"}}' "$1" > "$HOME/.claude/settings.json"; }

echo "임시 폴더: $TMP"
# ── 첫 턴: 넘긴 인자와 환경 변수, 토큰, 모델
S="$(new --permission-mode manual)" || fail "grok 세션을 만든다"
ask "$S" "say 안녕" | grep -c "안녕" > /dev/null || fail "첫 턴"
ask "$S" "say 둘" > /dev/null || fail "둘째 턴"
got '
a = talk[0]["argv"]; i = a.index("agent")
assert a[i:] == ["agent", "--no-leader", "stdio"], a
assert a[:2] == ["--permission-mode", "default"], a
allow = [a[n + 1] for n, x in enumerate(a[:i]) if x == "--allow"]
assert "MCPTool(porchr__session_list)" in allow and "MCPTool(porchr__session_spawn)" not in allow, allow
assert talk[0]["keys"] == ["GROK_AUTO_PERMISSION_MODE"], talk[0]["keys"]
assert not r("session/set_mode") and not r("authenticate"), "모드는 인자로만"
' || fail "띄울 때 넘긴 것"
see "$S" '
l = k("agent_launch")[0]
assert "XAI_API_KEY" in l["envRemoved"] and "GROK_SESSION_ID" in l["envRemoved"] and l["envSet"] == ["GROK_AUTO_PERMISSION_MODE=0"], l
assert "session_list" in l["mcpServers"][0]["allowedTools"], l["mcpServers"]
t = [x["tokens"]["models"][0] for x in k("turn_ended")]
assert [(x["model"], x["inputTokens"], x["outputTokens"], x["cacheReadTokens"], x["costUsd"]) for x in t] == [("grok-4.7", 60, 20, 40, 0.0025)] * 2, ("턴마다 그 턴의 몫", t)
assert [(x["used"], x["size"]) for x in k("usage_update")] == [(1200, 256000), (1300, 256000)], k("usage_update")
st = {}
for x in k("session_state"): st.update(x)
assert (st["model"], st["modelName"], st["agentVersion"], st["effort"]["level"], st["permissionMode"]) == ("grok-4.7", "Grok 4.7", "1.0.116", "xhigh", "default"), st
m = {x["value"]: x for x in k("available_models")[-1]["models"]}
assert m["grok-4.6"]["effortLevels"] == ["low", "medium", "high", "xhigh"] and m["grok-4.6"]["displayName"] == "Grok 4.6", m
assert not k("agent_output"), ("진행 신호는 대화에 보이지 않는다", k("agent_output"))
assert all("_meta" not in x for x in k("agent_message_chunk", "agent_thought_chunk")), "조각의 자체 값은 원본에만"
' || fail "첫 두 턴의 이벤트"
ask "$S" "news" > /dev/null
see "$S" 'o = k("agent_output"); assert [x["source"] for x in o] == ["_x.ai/brand/new"], o' || fail "모르는 알림은 보인다"
pass "첫 턴: 인자·환경 변수, 묻지 않는 porchr 도구, 토큰·비용·맥락, 모델마다의 effort, 진행 신호"

# ── 권한 모드: 고른 manual이 Grok의 always-approve를 이긴다. Claude Code의 auto는 새 대화에서만 이긴다 (넘기는 환경 변수가 다시 여는 대화에는
#    듣지 않는다: 아래)
claude_mode auto; N="$(new --permission-mode manual)"
"$BIN" prompt "$N" "tool" --wait > "$TMP/p0.txt" & P=$!
wait_state "$N" awaiting_permission || fail "Claude Code 설정이 auto여도 새 대화는 묻는다: $("$BIN" ls)"
"$BIN" deny "$N" > /dev/null; wait "$P"
rm "$HOME/.claude/settings.json"; "$BIN" stop > /dev/null
"$BIN" prompt "$S" "tool" --wait > "$TMP/p1.txt" & P=$!
wait_state "$S" awaiting_permission || fail "manual이면 묻는다: $("$BIN" ls)"
"$BIN" allow "$S" > /dev/null; wait "$P"; grep -q "했다" "$TMP/p1.txt" || fail "허용: $(cat "$TMP/p1.txt")"
got 'assert len(r("session/resume")) == 1, "같은 대화를 잇는다"' || fail "코어를 다시 띄운 뒤 잇는다"
"$BIN" prompt "$S" "tool" --wait > "$TMP/p2.txt" & P=$!
wait_state "$S" awaiting_permission || fail "다시 묻는다"
"$BIN" deny "$S" > /dev/null; wait "$P"
got 'assert len(r("ran")) == 1, "거절한 것은 돌지 않는다"' || fail "거절"
pass "manual이 Grok과 Claude Code의 느슨한 설정을 이긴다"

# ── 넘기는 것으로 막을 수 없는 설정: Grok은 Claude Code의 acceptEdits·bypassPermissions를 편집 허용으로 읽고, 다시 여는 대화에서는 auto를 따른다.
#    띄우지 않고 알린다
for M in auto acceptEdits bypassPermissions; do
  claude_mode "$M"; "$BIN" stop > /dev/null
  ask "$S" "say 새면안된다" > "$TMP/m.txt" 2>&1 || true
  got 'assert not any("새면안된다" in p for p in prompts), "보냈다"' || fail "$M: manual을 지키지 못하면 보내지 않는다"
  see "$S" 'e = k("error")[-1]["message"]; assert ".claude/settings.json" in e and "'"$M"'" in e and "/import-claude" in e, e' || fail "$M: 까닭과 고칠 길"
done
mkdir -p "$SANDBOX/.git" "$SANDBOX/deep/.claude"; claude_mode auto
printf '{"permissions":{"defaultMode":"acceptEdits"}}' > "$SANDBOX/deep/.claude/settings.local.json"
D="$("$BIN" new --cwd "$SANDBOX/deep" --agent grok --permission-mode manual)"
ask "$D" "say 새면안된다" > /dev/null 2>&1 || true
see "$D" 'assert "settings.local.json" in k("error")[-1]["message"], k("error")' || fail "프로젝트의 설정도 본다"
# 처음부터 auto였다가 manual로 내린 세션도 다시 여는 것이다. auto로 되돌리면 돈다
L="$(new --permission-mode auto)"; ask "$L" "say 처음" > /dev/null; "$BIN" mode "$L" manual > /dev/null
ask "$L" "say 새면안된다" > /dev/null 2>&1 || true
got 'assert not any("새면안된다" in p for p in prompts), "보냈다"' || fail "manual로 내린 뒤 지키지 못하면 보내지 않는다"
"$BIN" mode "$L" auto > /dev/null; ask "$L" "say 돌아왔다" | grep -c "돌아왔다" > /dev/null || fail "auto로 되돌리면 돈다"
claude_mode bypassPermissions
B="$(new --permission-mode bypassPermissions)"; ask "$B" "tool" | grep -c "했다" > /dev/null || fail "bypass를 고른 세션은 그대로 돈다"
printf '[claude_compat]\nimported = true\n' > "$HOME/.grok/config.toml"
ask "$S" "say 이제 된다" | grep -c "이제 된다" > /dev/null || fail "Grok이 Claude 설정을 읽지 않으면 돈다"
rm "$HOME/.grok/config.toml"
# auto: acceptEdits는 auto가 원래 하는 것이라 돈다. bypassPermissions면 일부 도구가 분류기를 거치지 않아 띄우지 않는다
claude_mode acceptEdits; A="$(new --permission-mode auto)"; ask "$A" "tool" | grep -c "했다" > /dev/null || fail "auto + acceptEdits는 돈다"
claude_mode bypassPermissions; "$BIN" stop > /dev/null
ask "$A" "say 새면안된다" > /dev/null 2>&1 || true
got 'assert not any("새면안된다" in p for p in prompts), "보냈다"' || fail "auto + bypassPermissions는 보내지 않는다"
rm "$HOME/.claude/settings.json"
pass "고른 모드를 지키지 못하는 Claude Code 설정이면 보내지 않는다"

# 넘긴 모드가 듣지 않았다고 Grok이 알리면 그 턴을 멈춘다
"$BIN" stop > /dev/null; touch "$FAKE_GROK_DIR/loose"
ask "$S" "slow" > "$TMP/loose.txt" 2>&1 || true
see "$S" 't = k("turn_ended")[-1]; assert t["isError"] and "manual" in k("error")[-1]["message"], (t, k("error")[-1])
assert [x["permissionMode"] for x in k("session_state") if "permissionMode" in x][-1] == "default", "느슨한 모드를 세션의 모드로 적지 않는다"' || fail "알린 모드가 다르면 멈춘다"
rm "$FAKE_GROK_DIR/loose"
ask "$S" "say 다시" | grep -c "다시" > /dev/null || fail "그 뒤 다음 질문은 새로 띄운다"
pass "넘긴 모드가 듣지 않으면 멈춘다"

# ── 도는 세션에서 모드 바꾸기: Grok은 띄울 때만 정한다. 프로세스를 닫고 다음 질문이 고른 모드로 잇는다
[ "$("$BIN" mode "$S" auto --json | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["mode"])')" = auto ] || fail "auto로"
ask "$S" "tool" | grep -c "했다" > /dev/null || fail "auto로 돈다"
got 'a = talk[-1]; assert a["argv"][:2] == ["--permission-mode", "auto"] and a["keys"] == [], a
assert r("session/resume")[-1]["sessionId"] == r("session/resume")[0]["sessionId"], "같은 대화"' || fail "auto로 이어 띄운다"
"$BIN" mode "$S" > /dev/null || fail "다음 모드"
"$BIN" prompt "$S" "tool" --wait > /dev/null & P=$!
wait_state "$S" awaiting_permission || fail "auto의 다음은 bypass를 건너뛴 manual: $("$BIN" ls)"
"$BIN" mode "$S" bypassPermissions > "$TMP/busy.txt" 2>&1 && fail "턴 중에는 바꾸지 않는다"
grep -q "턴이 끝난" "$TMP/busy.txt" || fail "까닭: $(cat "$TMP/busy.txt")"
"$BIN" allow "$S" > /dev/null; wait "$P"
"$BIN" mode "$S" plan > "$TMP/plan.txt" 2>&1 && fail "모르는 모드"
grep -q "manual, auto, bypassPermissions" "$TMP/plan.txt" || fail "고를 수 있는 모드: $(cat "$TMP/plan.txt")"
F="$(new --permission-mode manual)"; "$BIN" mode "$F" auto > /dev/null || fail "질문 전에도 바꾼다"
ask "$F" "tool" | grep -c "했다" > /dev/null || fail "질문 전에 바꾼 모드로 뜬다"
# 뒤에서 도는 일이 있으면 바꾸지 않는다: 다시 띄우면 끊긴다
ask "$F" "bg" > /dev/null
"$BIN" mode "$F" manual > "$TMP/bg.txt" 2>&1 && fail "뒤에서 도는 일이 있는데 바꿨다"
grep -q "뒤에서 도는 일 1개" "$TMP/bg.txt" || fail "까닭: $(cat "$TMP/bg.txt")"
ask "$F" "bgdone" > /dev/null; "$BIN" mode "$F" manual > /dev/null || fail "일이 끝나면 바꾼다"
ask "$F" "bgsub" > /dev/null
"$BIN" mode "$F" auto > "$TMP/bg.txt" 2>&1 && fail "뒤에서 도는 하위 에이전트가 있는데 바꿨다"
grep -q "뒤에서 도는 일 1개" "$TMP/bg.txt" || fail "까닭 (하위 에이전트): $(cat "$TMP/bg.txt")"
sleep 1.2; "$BIN" mode "$F" auto > /dev/null || fail "하위 에이전트가 끝나면 바꾼다"
see "$F" 'assert not k("agent_output"), ("뒤에서 도는 일의 신호는 보이지 않는다", k("agent_output"))' || fail "신호"
pass "도는 세션에서 모드 바꾸기"

# ── /always-approve: Grok에 보내면 묻지 않는 모드가 되는데 알리지 않는다. 보내지 않고 porchr에서 바꾸라고 알린다
for W in "/always-approve" " /always-approve on" "/auto-review" "/auto" "/yolo"; do
  ask "$S" "$W" > "$TMP/yolo.txt" 2>&1 || true
  see "$S" 'e = k("error")[-1]["message"]; assert "'"${W## }"'".split()[0] in e and "porchr mode" in e, e; assert k("turn_ended")[-1]["isError"]' || fail "$W: 알린다"
done
got 'assert not any(p.strip().startswith("/") for p in prompts), prompts' || fail "보내지 않는다"
"$BIN" prompt "$S" "tool" --wait > /dev/null & P=$!
wait_state "$S" awaiting_permission || fail "그 뒤에도 manual이다"
"$BIN" cancel "$S" > /dev/null; wait "$P"
pass "/always-approve는 보내지 않는다"

# ── 하위 에이전트의 글: 그것을 띄운 도구 호출의 안쪽으로. 멈추기
ask "$S" "sub" | grep -c "하위 에이전트가 답했다" > /dev/null || fail "하위 에이전트"
see "$S" '
c = [x for x in k("agent_message_chunk") if x.get("_meta", {}).get("porchr", {}).get("parentToolCallId") == "call-sub"]
assert "".join(x["content"]["text"] for x in c) == "키위" and len({x["messageId"] for x in c}) == 1, c
assert not any(x["source"].startswith("session/update") for x in k("agent_output")), k("agent_output")' || fail "하위 에이전트의 글"
"$BIN" prompt "$S" "slow" --wait > "$TMP/c.txt" & P=$!
wait_state "$S" running || fail "도는 중"; sleep 0.3
"$BIN" cancel "$S" > /dev/null; wait "$P"; grep -q "\[턴 끝\] cancelled" "$TMP/c.txt" || fail "멈춘 턴: $(tail -3 "$TMP/c.txt")"
pass "하위 에이전트의 글, 멈추기"

# ── 모델·effort, 모르는 effort
"$BIN" spec "$S" --model grok-4.6 --effort low > /dev/null || fail "spec 바꾸기"
got 'a = [(x["configId"], x["value"]) for x in r("session/set_config_option")][-2:]; assert a == [("model", "grok-4.6"), ("reasoning_effort", "low")], a' || fail "보낸 spec"
"$BIN" new --cwd "$SANDBOX" --agent grok --effort max > "$TMP/eff.txt" 2>&1 && fail "모르는 effort"
grep -q "xhigh" "$TMP/eff.txt" || fail "고를 수 있는 effort: $(cat "$TMP/eff.txt")"
pass "모델·effort"

# ── 처음 실행 답은 에이전트마다
"$BIN" setup --permission-mode bypass > /dev/null; "$BIN" setup --agent grok --permission-mode manual > "$TMP/setup.txt" || fail "grok의 답"
G="$(new)"; "$BIN" prompt "$G" "tool" --wait > /dev/null & P=$!
wait_state "$G" awaiting_permission || fail "claude의 답(bypass)이 아니라 grok의 답(manual)으로 뜬다"
"$BIN" allow "$G" > /dev/null; wait "$P"
pass "처음 실행 답은 에이전트마다"

# ── 로그인: 하지 않았으면 할 일을 알린다. porchr login은 grok login을 그대로 띄운다
"$BIN" stop > /dev/null; touch "$FAKE_GROK_DIR/logged-out"
ask "$G" "say 하나" > /dev/null 2>&1 || true
see "$G" 'e = k("error")[-1]["message"]; assert "porchr login --agent grok" in e, e; assert k("turn_ended")[-1]["isError"]' || fail "로그인 안 됨"
"$BIN" login --agent grok --device-auth > "$TMP/login.txt" 2>&1 || fail "porchr login: $(cat "$TMP/login.txt")"
grep -q "가짜 로그인 끝" "$TMP/login.txt" && grep -q "XAI_API_KEY" "$TMP/login.txt" || fail "그 CLI의 글과 뺀 이름: $(cat "$TMP/login.txt")"
got 'assert r("login") == [{"argv": ["login", "--device-auth"], "keys": []}], r("login")' || fail "넘긴 것"
ask "$G" "say 둘" | grep -c "둘" > /dev/null || fail "로그인한 뒤 같은 세션"
"$BIN" login --agent 없는것 > "$TMP/login2.txt" 2>&1 && fail "모르는 에이전트"
grep -q "claude, grok" "$TMP/login2.txt" || fail "로그인할 수 있는 에이전트: $(cat "$TMP/login2.txt")"
# 터미널에서 연 대화는 이어받지 못한다: id와 폴더를 주면 된다고 하지 않는다
for what in "agent-sessions --agent grok" "new --agent grok --agent-session 01a2ba50-ddc6-7650-868c-c7759a7dd7c3 --cwd $SANDBOX"; do
  "$BIN" $what > "$TMP/adopt.txt" 2>&1 && fail "이어받기는 거절한다: $what"
  grep -q "Grok의 대화는 이어받지 못한다" "$TMP/adopt.txt" || fail "이어받지 못하는 까닭: $(cat "$TMP/adopt.txt")"
done
pass "로그인, 이어받기는 거절"

# ── 설정: 기본 에이전트, [grok]
"$BIN" stop > /dev/null
printf 'lang = "ko"\ndefault_agent = "grok"\n[claude]\ndefault_permission_mode = "bypassPermissions"\ndefault_model = "opus"\n[grok]\ndefault_permission_mode = "auto"\ndefault_model = "grok-4.6"\ndefault_effort = "medium"\npass_env = ["XAI_API_KEY"]\n' > "$PORCHR_CONFIG"
C="$("$BIN" new --cwd "$SANDBOX")" || fail "에이전트를 적지 않은 새 세션"
"$BIN" ls | grep "$C" | grep -c grok > /dev/null || fail "기본 에이전트로 연다: $("$BIN" ls)"
ask "$C" "say 하나" > /dev/null
got 'a = talk[-1]; assert a["argv"][:2] == ["--permission-mode", "auto"] and a["keys"] == ["XAI_API_KEY"], a
o = [(x["configId"], x["value"]) for x in r("session/set_config_option")][-2:]; assert o == [("model", "grok-4.6"), ("reasoning_effort", "medium")], o' || fail "[grok] 설정"
U="$("$BIN" new --cwd "$SANDBOX" --parent "$C")" || fail "sub"
"$BIN" ls | grep "$U" | grep -c grok > /dev/null || fail "sub는 부모와 같은 에이전트"
K="$("$BIN" new --cwd "$SANDBOX" --agent claude)"; KS="$("$BIN" new --cwd "$SANDBOX" --parent "$K")"
"$BIN" ls | grep "$KS" | grep -c claude > /dev/null || fail "기본 에이전트가 grok이어도 claude의 sub는 claude"
pass "기본 에이전트와 [grok]"

E2E_PASSED=1
echo "모두 통과"
