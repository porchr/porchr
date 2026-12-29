#!/bin/bash
# 가짜 Antigravity CLI(tests/fake_agy.py)로 코어를 끝까지 돌려 본다. 사용량이 들지 않는다. 다른 e2e와 서로 기대지 않는다 (같이 돌려도 된다).
# 확인: 넘기는 인자·환경 변수, 고른 권한 모드보다 느슨한 사용자 설정이면 보내지 않는다, 모드 바꾸기(턴 사이는 도는 프로세스에, bypass는 다시
#       띄워서, 턴 중에는 거절), 묻지 않는 porchr 도구, 그 턴의 토큰, 모델마다의 effort, 로그인·모델 확인 명령, [antigravity] 설정
# 실행: bash tests/e2e_antigravity.sh   (먼저 cargo build. 다른 바이너리로 돌리려면 PORCHR_BIN=…)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${PORCHR_BIN:-$ROOT/target/debug/porchr}"
. "$ROOT/tests/test_tmp.sh"
TMP="$(test_tmp_new porchr-agy "$BIN")"
SANDBOX="$TMP/sandbox"; mkdir -p "$SANDBOX" "$TMP/home/.gemini/antigravity-cli" "$TMP/home/.claude"
export PORCHR_SOCKET="$TMP/core.sock" PORCHR_STATE_DIR="$TMP/state" PORCHR_DATA_DIR="$TMP/data" PORCHR_CONFIG="$TMP/config.toml"
export HOME="$TMP/home" CLAUDE_CONFIG_DIR="$TMP/home/.claude"
export PORCHR_CLAUDE_BIN="$ROOT/tests/fake_claude.py" PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl"
export PORCHR_GROK_BIN=/no-such-dir/grok PORCHR_ANTIGRAVITY_BIN="$ROOT/tests/fake_agy.py" FAKE_AGY_DIR="$TMP/agy"
unset PORCHR_TEST_ACP_BIN
export GEMINI_API_KEY=fake-key AGY_ADC_AUTH=true AGY_CLI_THEME=dark ANTIGRAVITY_AGENT=1 CLAUDECODE=1 HERDR_PANE_ID=fake TMUX=/tmp/fake,1,0
mkdir -p "$FAKE_AGY_DIR"
printf 'lang = "ko"\n' > "$PORCHR_CONFIG"
SETTINGS="$HOME/.gemini/antigravity-cli/settings.json"

pass() { echo "  ok  $*"; }
fail() {
  echo "FAIL: $*"
  echo "--- core.log (끝 20줄)"; tail -20 "$TMP/state/logs/core.log" 2>/dev/null || true
  exit 1
}
cleanup() { "$BIN" stop >/dev/null 2>&1 || true; test_tmp_done "$TMP" "${E2E_PASSED:-}"; }
trap cleanup EXIT

new() { "$BIN" new --cwd "$SANDBOX" --agent antigravity "$@"; }
ask() { "$BIN" prompt "$1" "$2" --wait; }
see() {
  "$BIN" events "$1" > "$TMP/see.jsonl"
  python3 -I - "$TMP/see.jsonl" "$2" <<'PY'
import json, sys
E = [json.loads(l) for l in open(sys.argv[1])]
k = lambda *names: [e["payload"] for e in E if e["kind"] in names]
state = {}
for x in k("session_state"): state.update(x)
exec(sys.argv[2])
PY
}
# 가짜 agy가 받은 것 (r: 종류마다의 목록, talk: 대화를 연 실행만, sets: 바꾼 설정)
got() {
  python3 -I - "$FAKE_AGY_DIR/requests.jsonl" "$1" <<'PY'
import json, sys
L = [json.loads(l) for l in open(sys.argv[1])]
r = lambda kind: [x["v"] for x in L if x["kind"] == kind]
opened = {x["pid"] for x in L if x["kind"] in ("session/new", "session/resume")}
talk = [x["v"] for x in L if x["kind"] == "start" and x["pid"] in opened]
prompts = ["".join(b.get("text", "") for b in p["prompt"]) for p in r("session/prompt")]
sets = [(x["configId"], x["value"]) for x in r("session/set_config_option")]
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
# 물으면 답하고(allow·deny) 턴 끝을 기다린다. 묻지 않으면 실패
answered() { "$BIN" prompt "$1" "$2" --wait > "$TMP/ans.txt" & local P=$!; wait_state "$1" awaiting_permission || return 1; "$BIN" "$3" "$1" > /dev/null; wait "$P"; }
settings() { printf '%s' "$1" > "$SETTINGS"; }
# 보내지 않고 까닭을 알린다: 세션, 까닭에 있어야 할 글들
unsent() {
  local S="$1"; shift
  ask "$S" "say 새면안된다" > /dev/null 2>&1 || true
  got 'assert not any("새면안된다" in p for p in prompts), "보냈다"' || return 1
  see "$S" 'e = k("error")[-1]["message"]; assert all(w in e for w in '"$(python3 -I -c 'import json,sys; print(json.dumps(sys.argv[1:]))' "$@")"'), e'
}

echo "임시 폴더: $TMP"
# ── 첫 턴: 넘긴 인자와 환경 변수, 토큰, 모델
S="$(new --permission-mode manual)" || fail "antigravity 세션을 만든다"
ask "$S" "say 안녕" | grep -c "안녕" > /dev/null || fail "첫 턴"
ask "$S" "say 둘" > /dev/null || fail "둘째 턴"
got '
assert talk == [{"argv": ["acp"], "keys": ["AGY_CLI_THEME"]}], talk
assert not sets, ("이미 default라 걸 것이 없다", sets)
assert [m["name"] for m in r("session/new")[0]["mcpServers"]] == ["porchr"]' || fail "띄울 때 넘긴 것"
see "$S" '
l = k("agent_launch")[0]
assert {"GEMINI_API_KEY", "AGY_ADC_AUTH", "ANTIGRAVITY_AGENT"} <= set(l["envRemoved"]) and "session_list" in l["mcpServers"][0]["allowedTools"], l
t = [x["tokens"]["models"][0] for x in k("turn_ended")]
assert [(x["model"], x["inputTokens"], x["outputTokens"], x["cacheReadTokens"]) for x in t] == [("gemini-helium", 100, 20, 40)] * 2, ("턴마다 그 턴의 몫", t)
assert [(x["used"], x["size"]) for x in k("usage_update")] == [(1200, 1048576), (1300, 1048576)], k("usage_update")
assert (state["model"], state["modelName"], state["agentVersion"], state["effort"]["level"], state["permissionMode"]) == ("gemini-helium", "Gemini Helium", "1.6.4", "high", "default"), state
m = {x["value"]: (x["displayName"], x.get("effortLevels"), x.get("supportsEffort")) for x in k("available_models")[-1]["models"]}
assert m == {"gemini-helium": ("Gemini Helium", ["low", "medium", "high", "xhigh"], True), "gemini-4-hydrogen": ("Gemini Hydrogen", ["low", "medium", "high"], True), "argon-mini": ("Argon Mini", None, False)}, m
assert not k("agent_output"), k("agent_output")' || fail "첫 두 턴의 이벤트"
pass "첫 턴: 인자·환경 변수, 그 턴의 토큰, 모델마다의 effort"

# ── manual은 묻는다. 거절해도 턴은 이어지고, 거절한 것은 돌지 않는다
answered "$S" "tool" allow || fail "manual이면 묻는다: $("$BIN" ls)"; grep -q "했다" "$TMP/ans.txt" || fail "허용"
answered "$S" "tool" deny || fail "다시 묻는다"; grep -q "하지 않았다" "$TMP/ans.txt" || fail "거절: $(cat "$TMP/ans.txt")"
got 'assert len(r("ran")) == 1' || fail "거절한 것은 돌지 않는다"
pass "manual은 묻는다"

# ── 묻지 않는 porchr 도구: 연결이 "이번만 허용"으로 답한다. 다른 porchr 도구와 다른 서버의 같은 이름은 묻는다
ask "$S" "mcp session_list" | grep -c "불렀다" > /dev/null || fail "session_list는 묻지 않는다"
see "$S" 'assert not [x for x in k("permission_request") if "session_list" in json.dumps(x)], "대화에 묻는 것으로 보이지 않는다"' || fail "묻지 않는 도구"
answered "$S" "mcp session_spawn" deny || fail "session_spawn은 묻는다"
answered "$S" "mcp-other session_list" deny || fail "다른 서버의 session_list는 묻는다"
got 'a = [(x["title"], x.get("optionId")) for x in r("permission_answer")][-3:]; assert a == [("MCP Tool session_list", "allow"), ("MCP Tool session_spawn", "deny"), ("MCP Tool session_list", "deny")], a' || fail "답"
# 사용자가 agy 설정에서 MCP 도구를 묻게 했으면 porchr가 답하지 않는다
"$BIN" close "$S" > /dev/null; settings '{"permissions":{"ask":["mcp(porchr/*)"]}}'
answered "$S" "mcp session_list" allow || fail "ask 규칙이 있으면 묻는다"
see "$S" 'assert not k("agent_launch")[-1]["mcpServers"][0].get("allowedTools"), "띄운 기록에도 묻지 않는 도구가 없다"' || fail "띄운 기록"
rm "$SETTINGS"; "$BIN" close "$S" > /dev/null
pass "묻지 않는 porchr 도구"

# ── 사용자 설정의 toolPermission은 고른 모드를 이기는데 ACP로는 알려 주지 않는다: 지키지 못하면 보내지 않는다
"$BIN" stop > /dev/null; settings '{"toolPermission":"always-proceed"}'
unsent "$S" "$SETTINGS" "always-proceed" "manual" "request-review" || fail "manual + always-proceed"
A="$(new --permission-mode auto)"; unsent "$A" "always-proceed" "auto" || fail "auto + always-proceed"
B="$(new --permission-mode bypassPermissions)"; ask "$B" "tool" | grep -c "했다" > /dev/null || fail "bypass를 고른 세션은 돈다"
settings '{"toolPermission":"proceed-in-sandbox","enableTerminalSandbox":true}'
unsent "$S" "proceed-in-sandbox" "auto, bypassPermissions" || fail "manual + proceed-in-sandbox"
ask "$A" "tool" | grep -c "했다" > /dev/null || fail "auto는 원래 샌드박스 안의 명령을 묻지 않는다"
"$BIN" mode "$A" manual > "$TMP/loose.txt" 2>&1 && fail "도는 세션도 지키지 못할 모드로 바꾸지 않는다"
grep -q "proceed-in-sandbox" "$TMP/loose.txt" || fail "까닭: $(cat "$TMP/loose.txt")"
see "$A" 'assert state["permissionMode"] == "auto", state' || fail "못 바꾼 모드로 보이지 않는다"
# 도는 프로세스는 띄울 때의 설정 그대로다: 그사이 파일을 고쳤어도 닫기 전에는 바꾸지 않는다 (바꾸면 묻는 모드로 보이면서 묻지 않는다)
settings '{}'; "$BIN" mode "$A" manual > "$TMP/loose.txt" 2>&1 && fail "옛 설정으로 도는 프로세스를 바꿨다"
grep -q "porchr close" "$TMP/loose.txt" || fail "할 일: $(cat "$TMP/loose.txt")"
"$BIN" close "$A" > /dev/null; "$BIN" mode "$A" manual > /dev/null || fail "닫은 뒤에는 바꾼다"; answered "$A" "tool" allow || fail "고친 설정으로 뜨면 묻는다"
settings '{"toolPermission":"proceed-in-sandbox"}'; answered "$S" "tool" allow || fail "샌드박스를 켜지 않았으면 묻는다"
"$BIN" stop > /dev/null; settings '{}'; chmod 000 "$SETTINGS"
unsent "$S" "$SETTINGS" "읽지 못했다" || fail "설정을 읽지 못하면 보내지 않는다"
chmod 600 "$SETTINGS"; rm "$SETTINGS"
answered "$S" "tool" allow || fail "설정이 없으면 돈다"
pass "고른 모드보다 느슨한 설정이면 보내지 않는다"

# 모드를 고르지 않은 세션: agy 자기 설정대로 돈다. 묻지 않는 설정이면 묻는 모드로 보이지 않게 한다
N="$(new)"; ask "$N" "say 하나" > /dev/null; see "$N" 'assert state["permissionMode"] == "default", state' || fail "고르지 않으면 agy가 알린 모드"
settings '{"toolPermission":"always-proceed"}'
N="$(new)"; ask "$N" "tool" | grep -c "했다" > /dev/null || fail "고르지 않으면 agy 설정대로"
see "$N" 'assert state["permissionMode"] == "always-proceed", ("묻지 않는데 묻는 모드로 보인다", state)' || fail "실제로 도는 모드를 알린다"
# 앞 프로세스가 알린 manual이 머리줄에 남지 않는다. 설정을 되돌리고 다시 띄우면 다시 묻는 모드다
rm "$SETTINGS"; "$BIN" close "$N" > /dev/null; answered "$N" "tool" allow || fail "되돌린 설정대로"
see "$N" 'assert state["permissionMode"] == "default", state' || fail "다시 묻는 모드"
settings '{"toolPermission":"always-proceed"}'; "$BIN" close "$N" > /dev/null; ask "$N" "tool" | grep -c "했다" > /dev/null || fail "같은 세션을 다시 띄운다"
see "$N" 'assert state["permissionMode"] == "always-proceed", state' || fail "앞 프로세스의 모드가 남았다"
rm "$SETTINGS"
# 이미 그 모드인 세션에서 이름으로 골라도 고른 것이다: 뒤에 설정이 느슨해지면 보내지 않는다
N="$(new)"; ask "$N" "say 하나" > /dev/null; "$BIN" mode "$N" manual > /dev/null || fail "이미 묻는 모드에서 manual"
settings '{"toolPermission":"always-proceed"}'; "$BIN" close "$N" > /dev/null; unsent "$N" "always-proceed" "manual" || fail "고른 manual을 잇는다"
rm "$SETTINGS"
pass "모드를 고르지 않은 세션"

# ── 모드 바꾸기: 턴 사이에는 도는 프로세스에. 도는 턴은 앞 모드로 끝까지 돌아서 턴 중에는 거절한다
starts() { got 'print(len(talk))'; }
answered "$S" "tool" allow || fail "manual"; BEFORE="$(starts)"
"$BIN" mode "$S" auto > /dev/null || fail "auto로"; ask "$S" "tool" | grep -c "했다" > /dev/null || fail "auto로 돈다"
[ "$(starts)" = "$BEFORE" ] || fail "다시 띄우지 않는다"
"$BIN" prompt "$S" "twice" --wait > "$TMP/t.txt" & P=$!
wait_state "$S" running || fail "도는 중"
"$BIN" mode "$S" manual > "$TMP/busy.txt" 2>&1 && fail "턴 중에는 바꾸지 않는다"
grep -q "턴이 끝난 뒤" "$TMP/busy.txt" || fail "까닭: $(cat "$TMP/busy.txt")"
wait "$P"; see "$S" 'assert state["permissionMode"] == "auto", state' || fail "거절한 바꾸기는 보이지 않는다"
"$BIN" mode "$S" > /dev/null || fail "차례의 다음"; see "$S" 'assert state["permissionMode"] == "plan", state' || fail "auto의 다음은 plan"
"$BIN" mode "$S" > /dev/null; see "$S" 'assert state["permissionMode"] == "default", state' || fail "bypass는 차례에 없다"
got 'assert not any(v == "bypassPermissions" for _, v in sets), sets' || fail "bypass를 ACP로 보내지 않는다"
# bypass는 띄울 때의 인자뿐이다: 같은 대화를 이어 띄운다. ACP로는 default라고 답하지만 bypass로 보인다
"$BIN" mode "$S" bypassPermissions > /dev/null || fail "bypass로"
ask "$S" "tool" | grep -c "했다" > /dev/null || fail "bypass로 돈다"
got 'assert talk[-1]["argv"] == ["acp", "--dangerously-skip-permissions"], talk[-1]; assert r("session/resume")[-1]["sessionId"] == r("session/prompt")[0]["sessionId"], "같은 대화"' || fail "이어 띄운 인자"
see "$S" 'assert state["permissionMode"] == "bypassPermissions", state' || fail "bypass로 보인다"
"$BIN" mode "$S" manual > /dev/null || fail "bypass에서 manual로"; answered "$S" "tool" allow || fail "다시 묻는다"
got 'assert talk[-1]["argv"] == ["acp"], talk[-1]' || fail "인자 없이 다시 띄웠다"
ask "$S" "recall" | grep -c "say 안녕" > /dev/null || fail "대화를 잇는다"
pass "모드 바꾸기"

# 그 모드를 내놓지 않는 곳(샌드박스가 없으면 auto가 없다)이면 다른 모드로 돌리지 않고 알린다
touch "$FAKE_AGY_DIR/no-auto"; A="$(new --permission-mode auto)"
unsent "$A" "auto" || fail "auto를 내놓지 않으면 보내지 않는다"
rm "$FAKE_AGY_DIR/no-auto"
pass "내놓지 않는 모드"

# ── 이어 가면 agy는 모드·모델·effort를 처음 값으로 연다: 고른 것을 다시 건다. sub는 부모의 모드를 잇되 계획 모드는 잇지 않는다
"$BIN" spec "$S" --model gemini-4-hydrogen --effort low > /dev/null || fail "spec 바꾸기"
"$BIN" mode "$S" accept-edits > /dev/null; "$BIN" stop > /dev/null; ask "$S" "say 이어서" > /dev/null
got 'assert sets[-3:] == [("model", "gemini-4-hydrogen"), ("thought_level", "low"), ("mode", "accept-edits")], sets[-6:]' || fail "다시 건 것"
"$BIN" new --cwd "$SANDBOX" --agent antigravity --effort ultra > "$TMP/eff.txt" 2>&1 && fail "모르는 effort"
grep -q "xhigh, max" "$TMP/eff.txt" || fail "고를 수 있는 effort: $(cat "$TMP/eff.txt")"
U="$("$BIN" new --cwd "$SANDBOX" --parent "$S")"; ask "$U" "say 하나" > /dev/null; see "$U" 'assert state["permissionMode"] == "accept-edits", state' || fail "sub는 부모의 모드로"
"$BIN" mode "$S" plan > /dev/null; U="$("$BIN" new --cwd "$SANDBOX" --parent "$S")"; ask "$U" "say 하나" > /dev/null
see "$U" 'assert state["permissionMode"] == "default", state' || fail "계획 모드 sub는 일을 하지 못한다: 부모에게 정한 모드로"
pass "이어 가기, 모델·effort, sub"

"$BIN" prompt "$S" "slow" --wait > "$TMP/c.txt" & P=$!
wait_state "$S" running || fail "도는 중"; sleep 0.3
"$BIN" cancel "$S" > /dev/null; wait "$P"; grep -q "\[턴 끝\] cancelled" "$TMP/c.txt" || fail "멈춘 턴: $(tail -3 "$TMP/c.txt")"
pass "멈추기"

# ── 확인: 판은 initialize로, 로그인과 모델 목록은 agy의 명령으로 (계정은 남기지 않는다). 다른 길로 쓰는 사용자는 로그인 안 됨이 아니다
grep -q "antigravity 확인: 모델 3개" "$TMP/state/logs/core.log" || fail "대화 없이 모델 목록"
grep -q "antigravity 확인: 로그인 true" "$TMP/state/logs/core.log" || fail "로그인"
"$BIN" stop > /dev/null; touch "$FAKE_AGY_DIR/logged-out"
ask "$S" "say 하나" > /dev/null 2>&1 || true
see "$S" 'e = k("error")[-1]["message"]; assert "porchr login --agent antigravity" in e, e' || fail "로그인 안 됨"
for _ in $(seq 1 60); do grep -q "antigravity 확인: 로그인 false" "$TMP/state/logs/core.log" && break; sleep 0.1; done
grep -q "antigravity 확인: 로그인 false" "$TMP/state/logs/core.log" || fail "로그인 안 됨 확인"
"$BIN" login --agent antigravity --no-browser > "$TMP/login.txt" 2>&1 || fail "porchr login: $(cat "$TMP/login.txt")"
got 'assert r("login") == [{"argv": ["login", "--no-browser"], "keys": ["AGY_CLI_THEME"]}], r("login")' || fail "넘긴 것"
ask "$S" "say 둘" | grep -c "둘" > /dev/null || fail "로그인한 뒤 같은 세션"
grep -rq "someone@example.com" "$TMP/state" && fail "계정을 남겼다"
# 터미널에서 연 대화는 이어받지 못한다: id와 폴더를 주면 된다고 하지 않는다
for what in "agent-sessions --agent antigravity" "new --agent antigravity --agent-session 01a2ba50-ddc6-7650-868c-c7759a7dd7c3 --cwd $SANDBOX"; do
  "$BIN" $what > "$TMP/adopt.txt" 2>&1 && fail "이어받기는 거절한다: $what"
  grep -q "Antigravity의 대화는 이어받지 못한다" "$TMP/adopt.txt" || fail "이어받지 못하는 까닭: $(cat "$TMP/adopt.txt")"
done
pass "확인과 로그인, 이어받기는 거절"

# ── 설정과 처음 실행 답
"$BIN" stop > /dev/null
printf 'lang = "ko"\n[grok]\ndefault_model = "grok-4.7"\n[antigravity]\ndefault_permission_mode = "auto"\ndefault_model = "gemini-4-hydrogen"\ndefault_effort = "medium"\npass_env = ["GEMINI_API_KEY"]\n' > "$PORCHR_CONFIG"
C="$(new)"; ask "$C" "say 하나" > /dev/null
got 'assert sets[-3:] == [("model", "gemini-4-hydrogen"), ("thought_level", "medium"), ("mode", "auto")], sets[-4:]; assert talk[-1]["keys"] == ["AGY_CLI_THEME", "GEMINI_API_KEY"], talk[-1]' || fail "[antigravity] 설정"
printf 'lang = "ko"\n' > "$PORCHR_CONFIG"; "$BIN" setup --agent antigravity --permission-mode bypass > /dev/null || fail "처음 실행 답"
C="$(new)"; ask "$C" "tool" | grep -c "했다" > /dev/null || fail "답한 bypass로 뜬다"
got 'assert talk[-1]["argv"] == ["acp", "--dangerously-skip-permissions"], talk[-1]' || fail "답한 모드의 인자"
pass "[antigravity]와 처음 실행 답"

E2E_PASSED=1
echo "모두 통과"
