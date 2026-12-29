#!/bin/bash
# 에이전트를 섞어 띄우기와 거절하며 쓴 말: 가짜 Claude Code(fake_claude.py)·Grok(fake_grok.py)·Antigravity(fake_agy.py)·Codex(fake_codex.py)로 코어를 끝까지 돌려 본다.
# 사용량이 들지 않는다. 다른 e2e와 서로 기대지 않는다 (같이 돌려도 된다).
# 확인: 다른 에이전트의 sub·흐름 단계는 부모의 모드와 그 에이전트에 정해 둔 모드 가운데 더 엄한 쪽 (정해 둔 것이 없으면 manual), 모델·effort는
#       물려주지 않는다, 먼저 뜬 sub가 부모에게 모드를 적지 않는다, 거절하며 쓴 말은 그 턴이 끝난 뒤 다음 글로 한 번, Grok이 스스로 연 턴의 끝
# 실행: bash tests/e2e_mixed.sh   (먼저 cargo build. 다른 바이너리로 돌리려면 PORCHR_BIN=…)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${PORCHR_BIN:-$ROOT/target/debug/porchr}"
. "$ROOT/tests/test_tmp.sh"
TMP="$(test_tmp_new porchr-mixed "$BIN")"
SANDBOX="$TMP/sandbox"; mkdir -p "$SANDBOX" "$TMP/home/.claude" "$TMP/home/.grok" "$TMP/home/.codex" "$TMP/script"
export PORCHR_SOCKET="$TMP/core.sock" PORCHR_STATE_DIR="$TMP/state" PORCHR_DATA_DIR="$TMP/data" PORCHR_CONFIG="$TMP/config.toml"
export HOME="$TMP/home" CLAUDE_CONFIG_DIR="$TMP/home/.claude"
export PORCHR_CLAUDE_BIN="$ROOT/tests/fake_claude.py" PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl"
export PORCHR_FAKE_SCRIPT_DIR="$TMP/script" PORCHR_FAKE_PROMPT_LOG="$TMP/prompts.log" PORCHR_FAKE_MCP_LOG="$TMP/mcp.log" PORCHR_FAKE_ARGV_LOG="$TMP/argv.log"
export PORCHR_GROK_BIN="$ROOT/tests/fake_grok.py" FAKE_GROK_DIR="$TMP/grok"
export PORCHR_ANTIGRAVITY_BIN="$ROOT/tests/fake_agy.py" FAKE_AGY_DIR="$TMP/agy"
export PORCHR_CODEX_BIN="$ROOT/tests/fake_codex.py" FAKE_CODEX_DIR="$TMP/codex" CODEX_HOME="$TMP/home/.codex"
unset GROK_HOME GROK_AUTO_PERMISSION_MODE PORCHR_TEST_ACP_BIN
mkdir -p "$FAKE_GROK_DIR" "$FAKE_AGY_DIR" "$FAKE_CODEX_DIR"; : > "$TMP/prompts.log"; : > "$TMP/mcp.log"
printf 'lang = "ko"\n' > "$PORCHR_CONFIG"

pass() { echo "  ok  $*"; }
fail() {
  echo "FAIL: $*"
  echo "--- core.log (끝 20줄)"; tail -20 "$TMP/state/logs/core.log" 2>/dev/null || true
  exit 1
}
cleanup() { "$BIN" stop >/dev/null 2>&1 || true; test_tmp_done "$TMP" "${E2E_PASSED:-}"; }
trap cleanup EXIT

# 되비춘 질문 줄은 뺀다: 답을 찾는 grep이 질문에 걸린다
ask() { "$BIN" prompt "$1" "$2" --wait | sed '/^> /d'; }
see() {
  "$BIN" events "$1" > "$TMP/see.jsonl"
  python3 -I - "$TMP/see.jsonl" "$2" <<'PY'
import json, sys
E = [json.loads(l) for l in open(sys.argv[1])]
k = lambda *names: [e["payload"] for e in E if e["kind"] in names]
said = lambda kind="agent_message_chunk": "".join(p["content"].get("text", "") for p in k(kind))
users = [p["content"].get("text", "") for p in k("user_message_chunk")]
kinds = [e["kind"] for e in E]
exec(sys.argv[2])
PY
}
# 가짜 Grok이 받은 것 (talk: 대화를 연 실행의 인자, prompts: 받은 질문)
got() {
  python3 -I - "$FAKE_GROK_DIR/requests.jsonl" "$1" <<'PY'
import json, sys
L = [json.loads(l) for l in open(sys.argv[1])]
r = lambda kind: [x["v"] for x in L if x["kind"] == kind]
opened = {x["pid"] for x in L if x["kind"] in ("session/new", "session/resume")}
talk = [x["v"]["argv"] for x in L if x["kind"] == "start" and x["pid"] in opened]
mode = lambda a: a[a.index("--permission-mode") + 1] if "--permission-mode" in a else None
prompts = ["".join(b.get("text", "") for b in p["prompt"]) for p in r("session/prompt")]
exec(sys.argv[2])
PY
}
wait_for() { for _ in $(seq 150); do eval "$1" && return 0; sleep 0.1; done; return 1; }
wait_state() { wait_for '"$BIN" ls | grep "'"$1"'" | grep -q " '"$2"' "'; }
script() { printf '%s' "$2" > "$PORCHR_FAKE_SCRIPT_DIR/$1.json"; }
mcp_of() { python3 -I -c 'import json,sys; [print(json.dumps(r,ensure_ascii=False)) for r in map(json.loads,open(sys.argv[1])) if r["cwd"]==sys.argv[2] and r.get("name")==sys.argv[3]]' "$TMP/mcp.log" "$1" "$2"; }
meta() { python3 -I -c 'import json,sys; m=json.load(open(sys.argv[1])); print(":".join(str(m.get(k)) for k in sys.argv[2:]))' "$TMP/state/sessions/$1/session.json" "${@:2}"; }
sub_of() { python3 -I - "$TMP/state/sessions" "$1" <<'PY'
import json, os, sys
subs = [json.load(open(p)) for d in os.listdir(sys.argv[1]) if os.path.exists(p := os.path.join(sys.argv[1], d, "session.json"))]
print(max((m for m in subs if m.get("parentSessionId") == sys.argv[2]), key=lambda m: m["createdTs"])["sessionId"])
PY
}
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
main() { mkdir -p "$SANDBOX/$1"; "$BIN" new --cwd "$SANDBOX/$1" --agent "$2" "${@:3}"; }

echo "임시 폴더: $TMP"
# ── 에이전트가 다른 에이전트의 sub를 띄운다. Grok에 정해 둔 모드가 없다: main이 bypass여도 manual이고, main의 모델·effort는 가지 않는다
script spawn.0 '{"calls":[{"name":"session_spawn","arguments":{"message":"tool","agent":"grok"}}],"reply":"띄웠다"}'
M="$(main spawn claude --permission-mode bypassPermissions --model opus --effort high)"
ask "$M" "Grok에게 맡겨" > /dev/null
mcp_of spawn session_spawn | grep -q '"isError": false' || fail "다른 에이전트의 sub를 띄운다: $(mcp_of spawn session_spawn)"
mcp_of spawn session_spawn | grep -q 'agent: grok, permission mode: manual' || fail "도구 결과에 에이전트와 모드: $(mcp_of spawn session_spawn)"
S="$(sub_of "$M")"; [ "$(meta "$S" agent permissionMode permissionOrigin model effort)" = "grok:manual:stricter:None:None" ] || fail "sub의 메타: $(meta "$S" agent permissionMode permissionOrigin model effort)"
wait_state "$S" awaiting_permission || fail "묻는다: $("$BIN" ls)"
got 'assert mode(talk[-1]) == "default" and not r("session/set_config_option"), (talk[-1], r("session/set_config_option"))' || fail "넘긴 것"
[ "$(meta "$M" agent permissionMode)" = "claude:bypassPermissions" ] || fail "main은 그대로"
"$BIN" allow "$S" > /dev/null; wait_state "$S" idle || fail "sub의 턴"
script agents.0 '{"calls":[{"name":"session_spawn","arguments":{"message":"x","agent":"nope"}},{"name":"session_spawn","arguments":{"message":"x","agent":"grok","model":"opus"}},{"name":"session_spawn","arguments":{"message":"say 됐다","agent":"grok","model":"grok-4.6","effort":"low"}}],"reply":"끝"}'
A="$(main agents claude --permission-mode manual)"; ask "$A" "고르기" > /dev/null
mcp_of agents session_spawn | sed -n 1p | grep -q 'claude, codex, grok' || fail "모르는 에이전트: $(mcp_of agents session_spawn | sed -n 1p)"
mcp_of agents session_spawn | sed -n 2p | grep -q 'grok-4.7, grok-4.6' || fail "그 에이전트의 모델로 본다: $(mcp_of agents session_spawn | sed -n 2p)"
S="$(sub_of "$A")"; [ "$(meta "$S" agent model modelOrigin effort)" = "grok:grok-4.6:agent_pick:low" ] || fail "고른 모델: $(meta "$S" agent model modelOrigin effort)"
pass "session_spawn의 agent: 정해 둔 모드가 없으면 manual, 모델은 물려주지 않는다, 고른 모델은 그 에이전트의 것으로 본다"

# ── 더 엄한 쪽: main의 모드와 Grok에 답해 둔 모드
mixed() { # 폴더, main의 에이전트와 모드, sub의 에이전트 → sub가 뜬 모드
  local m s
  m="$(main "$1" "$2" --permission-mode "$3")"; s="$("$BIN" new --cwd "$SANDBOX/$1" --parent "$m" --agent "$4")" || return 1
  "$BIN" prompt "$s" "say 하나" --wait > /dev/null 2>&1 || true
  meta "$s" agent permissionMode permissionOrigin
}
"$BIN" setup --agent grok --permission-mode auto > /dev/null
[ "$(mixed m1 claude bypassPermissions grok)" = "grok:auto:setup" ] || fail "main bypass, Grok auto → auto"
[ "$(mixed m2 claude manual grok)" = "grok:manual:stricter" ] || fail "main manual, Grok auto → manual"
[ "$(mixed m3 claude plan grok)" = "grok:manual:stricter" ] || fail "main plan → manual"
[ "$(mixed m4 claude acceptEdits grok)" = "grok:manual:stricter" ] || fail "셋에 맞지 않는 main의 모드 → manual"
"$BIN" setup --agent claude --permission-mode bypass > /dev/null
[ "$(mixed m5 grok auto claude)" = "claude:auto:stricter" ] || fail "Grok main auto, Claude bypass → auto"
[ "$(mixed m6 grok manual claude)" = "claude:manual:stricter" ] || fail "Grok main manual → manual"
# 설정 파일이 Grok sub의 모드를 적었어도 main보다 느슨해지지 않는다. main이 더 느슨하면 적은 것이다
printf 'lang = "ko"\n[[defaults]]\nagent = "grok"\nkind = "sub"\npermission_mode = "bypassPermissions"\nmodel = "grok-4.6"\n' > "$PORCHR_CONFIG"
[ "$(mixed m7 claude manual grok)" = "grok:manual:stricter" ] || fail "설정 파일의 bypass도 main의 manual을 넘지 못한다"
[ "$(mixed m8 claude bypassPermissions grok)" = "grok:bypassPermissions:config" ] || fail "main도 bypass면 설정 파일의 값"
printf 'lang = "ko"\n' > "$PORCHR_CONFIG"
# Antigravity도 같다. 자기만의 모드(accept-edits)는 다른 에이전트에게 셋에 맞지 않는 것이다
[ "$(mixed a1 claude bypassPermissions antigravity)" = "antigravity:manual:stricter" ] || fail "Antigravity에 정해 둔 모드가 없으면 manual"
"$BIN" setup --agent antigravity --permission-mode bypass > /dev/null
[ "$(mixed a2 claude bypassPermissions antigravity)" = "antigravity:bypassPermissions:setup" ] || fail "main bypass, Antigravity bypass → bypass"
[ "$(mixed a3 grok auto antigravity)" = "antigravity:auto:stricter" ] || fail "Grok main auto, Antigravity bypass → auto"
[ "$(mixed a4 antigravity accept-edits grok)" = "grok:manual:stricter" ] || fail "Antigravity main accept-edits → manual"
[ "$(mixed a5 antigravity bypassPermissions grok)" = "grok:auto:setup" ] || fail "Antigravity main bypass, Grok auto → auto"
# Codex도 같다. 모드를 고르지 않고 사용자의 설정대로 도는 main의 모드는 셋에 맞지 않을 수 있다
[ "$(mixed c1 claude bypassPermissions codex)" = "codex:manual:stricter" ] || fail "Codex에 정해 둔 모드가 없으면 manual"
"$BIN" setup --agent codex --permission-mode bypass > /dev/null
[ "$(mixed c2 grok auto codex)" = "codex:auto:stricter" ] || fail "Grok main auto, Codex bypass → auto"
[ "$(mixed c3 codex auto antigravity)" = "antigravity:auto:stricter" ] || fail "Codex main auto, Antigravity bypass → auto"
[ "$(mixed c4 codex manual grok)" = "grok:manual:stricter" ] || fail "Codex main manual → manual"
pass "다른 에이전트의 sub는 main의 모드와 그 에이전트에 정해 둔 모드 가운데 더 엄한 쪽"

# ── main보다 먼저 뜬 sub: main에게 모드를 적지 않는다. main은 자기 답으로 뜬다. 뜨기 전에도 뜰 모드를 보인다
F="$(main first claude)"; S="$("$BIN" new --cwd "$SANDBOX/first" --parent "$F" --agent grok)"
rpc session.list '{}' > "$TMP/ls.json"
python3 -I -c 'import json,sys; i=next(x for x in json.load(open(sys.argv[1])) if x["sessionId"]==sys.argv[2]); assert i["launchPermissionMode"]=={"mode":"auto","origin":"setup"}, i' "$TMP/ls.json" "$S" || fail "뜰 모드 (Claude bypass, Grok auto)"
ask "$S" "say 먼저" > /dev/null
[ "$(meta "$F" permissionMode)" = None ] || fail "main에게 적었다: $(meta "$F" permissionMode)"
[ "$(meta "$S" permissionMode)" = auto ] || fail "sub: $(meta "$S" permissionMode)"
ask "$F" "나중" > /dev/null; [ "$(meta "$F" permissionMode permissionOrigin)" = "bypassPermissions:setup" ] || fail "main은 자기 답으로"
"$BIN" new --cwd "$SANDBOX/first" --parent "$F" --agent grok --permission-mode bypassPermissions > "$TMP/asked.txt" 2>&1 && fail "더 느슨한 모드를 골랐다"
grep -q "auto" "$TMP/asked.txt" || fail "따를 모드를 알린다: $(cat "$TMP/asked.txt")"
# main이 세션 안에서 바꾼 지금 모드를 본다
"$BIN" mode "$F" manual > /dev/null; S="$("$BIN" new --cwd "$SANDBOX/first" --parent "$F" --agent grok)"; ask "$S" "say 둘" > /dev/null
[ "$(meta "$S" permissionMode)" = manual ] || fail "main이 바꾼 모드: $(meta "$S" permissionMode)"
pass "먼저 뜬 sub는 다른 에이전트의 main에 모드를 적지 않는다"

# ── 흐름의 다음 단계: next_agent. 말하지 않으면 앞 단계의 에이전트. 되돌아와도 느슨해지지 않는다
script flow.g0.0 '{"calls":[{"name":"flow_handoff","arguments":{"report":"tool","next_agent":"grok","next_step":"둘째"}}],"reply":"넘겼다"}'
M="$(main flow claude --permission-mode bypassPermissions --model opus)"
"$BIN" prompt "$M" "흐름" --wait > /dev/null & P=$!
wait_state "$M" awaiting_permission || fail "사용자의 문"
"$BIN" events "$M" | grep '"permission_request"' | grep -q 'grok' || fail "승인할 것에 에이전트"
"$BIN" allow "$M" > /dev/null; wait "$P"
flow_sessions() { "$BIN" flow show "$M" --json | python3 -I -c 'import json,sys; f=json.load(sys.stdin); print(" ".join(s["sessionId"] for s in f.get("flow", f)["steps"]))'; }
wait_for '[ "$(flow_sessions | wc -w)" -eq 2 ]' || fail "다음 단계"
N="$(flow_sessions | cut -d" " -f2)"
wait_for '[ "$(meta "'"$N"'" permissionMode)" != None ]' || fail "단계의 모드"
[ "$(meta "$N" agent permissionMode permissionOrigin model)" = "grok:auto:setup:None" ] || fail "Grok 단계: $(meta "$N" agent permissionMode permissionOrigin model)"
wait_state "$N" idle || fail "Grok 단계의 턴"
got 'assert "[porchr] Flow handoff" in prompts[-1], prompts[-1]' || fail "보고가 Grok에"
"$BIN" handoff "$N" "say 셋째" > /dev/null; wait_for '[ "$(flow_sessions | wc -w)" -eq 3 ]' || fail "셋째 단계"
T="$(flow_sessions | cut -d" " -f3)"; [ "$(meta "$T" agent permissionMode)" = "grok:auto" ] || fail "고르지 않으면 앞 단계의 에이전트: $(meta "$T" agent permissionMode)"
wait_state "$T" idle || fail "셋째 단계의 턴"
"$BIN" handoff "$T" "넷째" --next-agent claude > /dev/null; wait_for '[ "$(flow_sessions | wc -w)" -eq 4 ]' || fail "넷째 단계"
T="$(flow_sessions | cut -d" " -f4)"; [ "$(meta "$T" agent permissionMode)" = "claude:auto" ] || fail "되돌아온 Claude는 앞 단계(auto)보다 느슨하지 않다: $(meta "$T" agent permissionMode)"
"$BIN" handoff "$T" "x" --next-agent nope > "$TMP/na.txt" 2>&1 && fail "모르는 에이전트"
grep -q "claude, codex, grok" "$TMP/na.txt" || fail "고를 수 있는 에이전트: $(cat "$TMP/na.txt")"
# 단계 안에서 고른 bypass는 그 단계의 것이다: 다시 띄워서 바꾸는 에이전트도 다음 단계는 그 단계에 정한 모드로 (같은 에이전트로도, 다른 에이전트로도)
for AG in grok antigravity; do
  M="$(main "own-$AG" "$AG" --permission-mode manual)"; ask "$M" "say 하나" > /dev/null
  "$BIN" mode "$M" bypassPermissions > /dev/null || fail "$AG: bypass로"; ask "$M" "tool" | grep -c "했다" > /dev/null || fail "$AG: 고른 bypass로 돈다"
  [ "$(meta "$M" permissionMode agentPermissionMode)" = "manual:bypassPermissions" ] || fail "$AG: 정한 모드는 그대로: $(meta "$M" permissionMode agentPermissionMode)"
  "$BIN" handoff "$M" "say 둘째" > /dev/null; wait_for '[ "$(flow_sessions | wc -w)" -eq 2 ]' || fail "$AG: 다음 단계"
  N="$(flow_sessions | cut -d" " -f2)"; wait_state "$N" idle || fail "$AG: 다음 단계의 턴"
  [ "$(meta "$N" agent permissionMode)" = "$AG:manual" ] || fail "$AG: 단계 안에서 고른 bypass를 이었다: $(meta "$N" agent permissionMode)"
  "$BIN" mode "$N" bypassPermissions > /dev/null; ask "$N" "say 셋" > /dev/null
  "$BIN" handoff "$N" "셋째" --next-agent claude > /dev/null; wait_for '[ "$(flow_sessions | wc -w)" -eq 3 ]' || fail "$AG: Claude 단계"
  T="$(flow_sessions | cut -d" " -f3)"; [ "$(meta "$T" agent permissionMode)" = "claude:manual" ] || fail "$AG: Claude 단계: $(meta "$T" agent permissionMode)"
done
pass "흐름의 다음 단계를 다른 에이전트로"

# ── 섞어 띄울 때의 제한은 한 단계 뒤에 풀리지 않는다: 설정 파일이 Grok의 흐름 단계·sub에 bypass를 줘도, manual인 Claude에서 이어진 Grok은
#    다음 단계도 sub도 manual이다. 처음부터 Grok인 세션은 설정 파일이 먼저다
printf 'lang = "ko"\n[[defaults]]\nagent = "grok"\nkind = "flow"\npermission_mode = "bypassPermissions"\n[[defaults]]\nagent = "grok"\nkind = "sub"\npermission_mode = "bypassPermissions"\n' > "$PORCHR_CONFIG"
M="$(main chain claude --permission-mode manual)"; ask "$M" "시작" > /dev/null
"$BIN" handoff "$M" "say 둘째" --next-agent grok > /dev/null; wait_for '[ "$(flow_sessions | wc -w)" -eq 2 ]' || fail "Grok 단계"
N="$(flow_sessions | cut -d" " -f2)"; wait_state "$N" idle || fail "Grok 단계의 턴"
[ "$(meta "$N" permissionMode permissionOrigin)" = "manual:stricter" ] || fail "둘째 단계: $(meta "$N" permissionMode permissionOrigin)"
S="$("$BIN" new --cwd "$SANDBOX/chain" --parent "$N")"; [ "$(meta "$S" agent permissionMode)" = "grok:manual" ] || fail "그 단계의 sub: $(meta "$S" agent permissionMode)"
"$BIN" handoff "$N" "say 셋째" > /dev/null; wait_for '[ "$(flow_sessions | wc -w)" -eq 3 ]' || fail "Grok의 다음 단계"
T="$(flow_sessions | cut -d" " -f3)"; [ "$(meta "$T" agent permissionMode)" = "grok:manual" ] || fail "셋째 단계: $(meta "$T" agent permissionMode)"
O="$(main own grok --permission-mode manual)"; S="$("$BIN" new --cwd "$SANDBOX/own" --parent "$O")"
[ "$(meta "$S" permissionMode permissionOrigin)" = "bypassPermissions:config" ] || fail "같은 에이전트끼리는 설정 파일이 먼저: $(meta "$S" permissionMode permissionOrigin)"
printf 'lang = "ko"\n' > "$PORCHR_CONFIG"
# 제한이 설정 파일의 더 엄한 값까지 버리지는 않는다: Grok(bypass)에서 이어진 Claude 단계
M="$(main loose grok --permission-mode bypassPermissions)"; ask "$M" "say 시작" > /dev/null
"$BIN" handoff "$M" "둘째" --next-agent claude > /dev/null; wait_for '[ "$(flow_sessions | wc -w)" -eq 2 ]' || fail "Claude 단계"
N="$(flow_sessions | cut -d" " -f2)"; wait_state "$N" idle || fail "Claude 단계의 턴"; [ "$(meta "$N" permissionMode)" = bypassPermissions ] || fail "둘 다 bypass: $(meta "$N" permissionMode)"
printf 'lang = "ko"\n[[defaults]]\nagent = "claude"\nkind = "flow"\npermission_mode = "auto"\n[[defaults]]\nagent = "claude"\nkind = "sub"\npermission_mode = "plan"\n' > "$PORCHR_CONFIG"
S="$("$BIN" new --cwd "$SANDBOX/loose" --parent "$N")"; [ "$(meta "$S" permissionMode permissionOrigin)" = "plan:config" ] || fail "설정 파일의 plan은 그대로: $(meta "$S" permissionMode permissionOrigin)"
"$BIN" mode "$N" manual > /dev/null; "$BIN" handoff "$N" "셋째" > /dev/null; wait_for '[ "$(flow_sessions | wc -w)" -eq 3 ]' || fail "Claude의 다음 단계"
T="$(flow_sessions | cut -d" " -f3)"; [ "$(meta "$T" agent permissionMode)" = "claude:manual" ] || fail "앞 단계가 지금 manual이면 정한 bypass로도 설정 파일의 auto로도 가지 않는다: $(meta "$T" agent permissionMode)"
printf 'lang = "ko"\n' > "$PORCHR_CONFIG"
# 답 파일을 읽지 못하면 manual
M="$(main broken claude --permission-mode bypassPermissions)"; ask "$M" "시작" > /dev/null; cp "$TMP/state/setup.json" "$TMP/setup.json"; printf '{' > "$TMP/state/setup.json"
"$BIN" handoff "$M" "say 둘째" --next-agent grok > /dev/null; wait_for '[ "$(flow_sessions | wc -w)" -eq 2 ]' || fail "답 파일이 망가졌을 때의 단계"
[ "$(meta "$(flow_sessions | cut -d" " -f2)" permissionMode)" = manual ] || fail "답 파일을 읽지 못하면 manual"
# 섞지 않은 세션은 설정 파일의 값이 있으면 답 파일이 망가져 있어도 sub를 만든다
printf 'lang = "ko"\n[[defaults]]\nagent = "claude"\nkind = "sub"\npermission_mode = "auto"\n' > "$PORCHR_CONFIG"
O="$(main plain claude)"; S="$("$BIN" new --cwd "$SANDBOX/plain" --parent "$O")" || fail "답 파일이 망가졌을 때 같은 에이전트의 sub"
[ "$(meta "$S" permissionMode permissionOrigin)" = "auto:config" ] || fail "설정 파일의 값: $(meta "$S" permissionMode permissionOrigin)"
printf 'lang = "ko"\n' > "$PORCHR_CONFIG"; cp "$TMP/setup.json" "$TMP/state/setup.json"
# 받아들인 모드는 그 뒤에 답을 바꿔도 그대로다
"$BIN" setup --agent grok --permission-mode manual > /dev/null
S="$("$BIN" new --cwd "$SANDBOX/broken" --parent "$M" --agent grok --permission-mode manual)"; "$BIN" setup --agent grok --permission-mode bypass > /dev/null
ask "$S" "say 하나" > /dev/null; [ "$(meta "$S" permissionMode)" = manual ] || fail "받아들인 모드: $(meta "$S" permissionMode)"
pass "섞어 띄울 때의 제한은 뒤 단계와 sub에도 남는다"

# ── 거절하며 쓴 말: 그 턴이 끝난 뒤 다음 글로 한 번
G="$(main deny grok --permission-mode manual)"
"$BIN" prompt "$G" "tool" --wait > /dev/null & P=$!
wait_state "$G" awaiting_permission || fail "묻는다"
"$BIN" deny "$G" --message "say 이렇게 해 줘" > /dev/null; wait "$P"
wait_for '"$BIN" events "'"$G"'" | grep -c turn_ended | grep -q "^2$"' || fail "쓴 말로 다음 턴"
see "$G" '
p = k("permission_resolved")[-1]; assert p["message"] == "say 이렇게 해 줘" and p["sentAfterTurn"] and "sentMessage" not in p, p
assert users == ["tool", "say 이렇게 해 줘"] and said() == "이렇게 해 줘", (users, said())
i = [n for n, x in enumerate(kinds) if x == "turn_ended"][0]; assert "user_message_chunk" in kinds[i:], "턴이 끝난 뒤"
assert not k("error") and not k("session_message"), (k("error"), k("session_message"))' || fail "거절하며 쓴 말"
got 'assert prompts[-1] == "say 이렇게 해 줘", prompts[-1]' || fail "쓴 말 그대로 간다"
# 턴을 잇는 에이전트: 턴이 끝날 때까지 기다린다. 먼저 보내 둔 다른 글보다 먼저다
"$BIN" prompt "$G" "stay" --wait > /dev/null & P=$!
wait_state "$G" awaiting_permission || fail "묻는다 (stay)"
"$BIN" send "$G" "say 먼저 보낸 글" > /dev/null
"$BIN" deny "$G" --message "say 거절하며 쓴 말" > /dev/null; sleep 0.4
got 'assert "거절하며" not in prompts[-1], "턴 도중에 보냈다"' || fail "턴이 끝날 때까지 기다린다"
wait "$P"; wait_for '"$BIN" events "'"$G"'" | grep -c turn_ended | grep -q "^5$"' || fail "두 글의 턴"
got 'assert prompts[-2:] == ["say 거절하며 쓴 말", "say 먼저 보낸 글"], prompts[-3:]' || fail "거절하며 쓴 말이 먼저"
pass "거절하며 쓴 말은 그 턴이 끝난 뒤 다음 글로"

# 사용자가 멈췄으면 보내지 않고 알린다. 말 없이 거절하면 아무것도 보내지 않는다
"$BIN" prompt "$G" "stay" --wait > /dev/null & P=$!
wait_state "$G" awaiting_permission || fail "묻는다 (멈추기)"
"$BIN" deny "$G" --message "say 보내지 않을 말" > /dev/null; "$BIN" cancel "$G" > /dev/null; wait "$P"; sleep 0.3
see "$G" 'assert "보내지 않을 말" in k("error")[-1]["message"] and "say 보내지 않을 말" not in users, (k("error"), users)' || fail "멈추면 보내지 않고 알린다"
# 닫아도 같다: 닫는 동안 턴을 마저 끝내는 에이전트여도 그 말이 우편함에 남지 않는다
"$BIN" prompt "$G" "stay" --wait > /dev/null 2>&1 & P=$!
wait_state "$G" awaiting_permission || fail "묻는다 (닫기)"
"$BIN" deny "$G" --message "say 닫아서 안 갈 말" > /dev/null; "$BIN" close "$G" > /dev/null; wait "$P" || true
see "$G" 'assert "닫아서 안 갈 말" in k("error")[-1]["message"] and k("turn_ended")[-1]["stopReason"] == "end_turn", (k("error"), k("turn_ended")[-1])' || fail "닫으면 보내지 않고 알린다"
[ ! -e "$TMP/state/sessions/$G/inbox.jsonl" ] || fail "우편함에 남았다: $(cat "$TMP/state/sessions/$G/inbox.jsonl")"
ask "$G" "say 이어서" | grep -c "이어서" > /dev/null || fail "그다음 질문이 바로 간다"
"$BIN" prompt "$G" "tool" --wait > /dev/null & P=$!
wait_state "$G" awaiting_permission || fail "묻는다 (말 없이)"
"$BIN" deny "$G" > /dev/null; wait "$P"; sleep 0.3
got 'assert prompts[-1] == "tool" and not any("보내지 않을" in p for p in prompts), prompts[-3:]' || fail "보내지 않는다"
wait_state "$G" idle || fail "쉰다"
pass "멈추면 거절하며 쓴 말을 보내지 않고 알린다"

# 멈춘 바로 뒤에 코어가 꺼져도 다음 코어가 보내지 않는다
"$BIN" prompt "$G" "stay" > /dev/null; wait_state "$G" awaiting_permission || fail "묻는다 (멈추고 끄기)"
"$BIN" deny "$G" --message "say 끄기 전에 멈춘 말" > /dev/null; "$BIN" cancel "$G" > /dev/null; "$BIN" stop > /dev/null; "$BIN" ls > /dev/null; sleep 0.5
got 'assert not any("끄기 전에" in p for p in prompts), prompts[-2:]' || fail "멈춘 뒤 코어가 꺼져도 보내지 않는다"
# 넘기기를 승인한 턴에서 거절하며 말을 쓰면, 그 말로 이은 턴이 끝난 뒤에 다음 단계를 띄운다. 그사이 코어가 다시 떠도 같다
M="$(main defer grok --permission-mode manual)"; "$BIN" prompt "$M" "stay" > /dev/null; wait_state "$M" awaiting_permission || fail "묻는다 (넘기기)"
"$BIN" handoff "$M" "say 다음 단계" > /dev/null; "$BIN" deny "$M" --message "stay 하나 더" > /dev/null
wait_for 'got "assert prompts[-1] == \"stay 하나 더\"" 2>/dev/null' || fail "쓴 말이 간다"; wait_state "$M" awaiting_permission || fail "쓴 말로 연 턴"
[ "$(flow_sessions | wc -w)" -eq 1 ] || fail "다음 단계가 먼저 떴다"
"$BIN" deny "$M" --message "stay 다시" > /dev/null; "$BIN" stop > /dev/null; "$BIN" ls > /dev/null
wait_for 'got "assert prompts[-1] == \"stay 다시\"" 2>/dev/null' || fail "다시 뜬 코어가 쓴 말을 보낸다"; wait_state "$M" awaiting_permission || fail "그 말로 연 턴"
[ "$(flow_sessions | wc -w)" -eq 1 ] || fail "다시 뜬 코어가 다음 단계를 먼저 띄웠다"
"$BIN" allow "$M" > /dev/null; wait_for '[ "$(flow_sessions | wc -w)" -eq 2 ]' || fail "턴이 끝나면 다음 단계"
pass "멈추고 끄기, 거절하며 쓴 말이 있으면 흐름의 다음 단계는 그 뒤에"

# sub: 거절한 턴의 끝은 main에 보고하지 않고, 쓴 말로 이은 턴의 끝을 한 번 보고한다. 코어가 다시 떠도 쓴 말은 간다
script rep.0 '{"calls":[{"name":"session_spawn","arguments":{"message":"tool","agent":"grok"}}],"reply":"맡겼다"}'
script rep.1 '{"reply":"보고를 받았다"}'
"$BIN" setup --agent grok --permission-mode manual > /dev/null
M="$(main rep claude --permission-mode manual)"; ask "$M" "맡겨" > /dev/null; S="$(sub_of "$M")"
wait_state "$S" awaiting_permission || fail "sub가 묻는다"
"$BIN" deny "$S" --message "say 고친 결과" > /dev/null
wait_for '"$BIN" events "'"$M"'" | grep -c turn_ended | grep -q "^2$"' || fail "보고로 main이 턴을 연다"; sleep 0.3
see "$M" 'm = k("session_message"); assert len(m) == 1 and m[0]["text"] == "고친 결과" and m[0]["stopReason"] == "end_turn", m' || fail "보고는 이은 턴의 끝 하나"
"$BIN" prompt "$S" "stay" > /dev/null; wait_state "$S" awaiting_permission || fail "묻는다 (다시 뜨기)"
"$BIN" deny "$S" --message "say 다시 뜬 뒤" > /dev/null; "$BIN" stop > /dev/null; "$BIN" ls > /dev/null
wait_for 'got "assert prompts[-1] == \"say 다시 뜬 뒤\"" 2>/dev/null' || fail "코어가 다시 떠도 보낸다"
pass "sub의 거절하며 쓴 말, 코어가 다시 떴을 때"

# ── Grok이 스스로 연 턴: 2초 조용해도 하나이고, 끝은 Grok의 알림으로. 그 턴의 토큰도 센다
W="$(main wake grok --permission-mode manual)"; ask "$W" "wake" > /dev/null
wait_for '"$BIN" events "'"$W"'" | grep -c turn_ended | grep -q "^2$"' || fail "스스로 연 턴의 끝"; sleep 0.5
see "$W" '
t = k("turn_ended"); assert len(t) == 2 and said() == "맡겼다스스로 한 말", (t, said())
m = t[1]["tokens"]["models"][0]; assert (m["inputTokens"], m["cacheReadTokens"], m["outputTokens"], m["costUsd"]) == (200, 100, 30, 0.005), m' || fail "스스로 연 턴"
pass "Grok이 스스로 연 턴의 끝과 토큰"

# ── 모드를 고르지 않고 연 세션(설정도 처음 실행 답도 없다)에서 뒤에 고른 모드: 다시 띄워서 바꾸는 에이전트(Grok)와 도는 프로세스를 바꾸는 에이전트
#    (Antigravity) 모두 sub도 다음 단계도 그것을 본다. 대화가 열리기 전에 실패한 세션에서 골라도 새로 띄울 때 넘긴다
"$BIN" stop > /dev/null; mv "$TMP/state/setup.json" "$TMP/setup-keep.json"
for AG in grok antigravity; do
  [ "$AG" = grok ] && OUT="$FAKE_GROK_DIR/logged-out" || OUT="$FAKE_AGY_DIR/logged-out"
  M="$(main "none-$AG" "$AG")"; ask "$M" "say 하나" > /dev/null; [ "$(meta "$M" permissionMode)" = None ] || fail "$AG: 모드를 고르지 않은 세션"
  "$BIN" mode "$M" manual > /dev/null || fail "$AG: manual"
  "$BIN" spec "$M" | grep -q "permission manual" || fail "$AG: porchr spec의 지금 모드: $("$BIN" spec "$M")"
  S="$("$BIN" new --cwd "$SANDBOX/none-$AG" --parent "$M")"; "$BIN" prompt "$S" "tool" --wait > /dev/null & P=$!
  wait_state "$S" awaiting_permission || fail "$AG: sub는 main에서 고른 manual로"; "$BIN" allow "$S" > /dev/null; wait "$P"
  "$BIN" handoff "$M" "say 둘째" > /dev/null; wait_for '[ "$(flow_sessions | wc -w)" -eq 2 ]' || fail "$AG: 다음 단계"
  N="$(flow_sessions | cut -d" " -f2)"; [ "$(meta "$N" permissionMode)" = manual ] || fail "$AG: 고른 manual을 다음 단계가 잇는다: $(meta "$N" permissionMode)"
  M="$(main "none2-$AG" "$AG")"; ask "$M" "say 하나" > /dev/null; "$BIN" mode "$M" bypassPermissions > /dev/null
  "$BIN" spec "$M" | grep -q "permission bypass" || fail "$AG: bypass로 도는데 다르게 보인다: $("$BIN" spec "$M")"
  "$BIN" ls | grep "$M" | grep -q "권한모드=bypass" || fail "$AG: porchr ls: $("$BIN" ls | grep "$M")"
  "$BIN" handoff "$M" "say 둘째" > /dev/null; wait_for '[ "$(flow_sessions | wc -w)" -eq 2 ]' || fail "$AG: 다음 단계"
  N="$(flow_sessions | cut -d" " -f2)"; [ "$(meta "$N" permissionMode)" = None ] || fail "$AG: 단계 안에서 고른 bypass를 이었다: $(meta "$N" permissionMode)"
  # 대화가 열리기 전에 실패했다
  touch "$OUT"; M="$(main "fail-$AG" "$AG")"; ask "$M" "say 하나" > /dev/null 2>&1 || true
  "$BIN" mode "$M" manual > /dev/null || fail "$AG: 실패한 세션의 모드"; rm "$OUT"
  "$BIN" prompt "$M" "tool" --wait > /dev/null & P=$!
  wait_state "$M" awaiting_permission || fail "$AG: 실패한 세션에서 고른 manual로 새로 띄운다"; "$BIN" allow "$M" > /dev/null; wait "$P"
  # 떠 있지 않아도 차례로 한 칸씩
  "$BIN" close "$M" > /dev/null; A="$("$BIN" mode "$M")"; C="$("$BIN" mode "$M")"; [ "$A" != "$C" ] || fail "$AG: 떠 있지 않은 세션의 차례가 멈췄다: $A $C"
done
"$BIN" stop > /dev/null; mv "$TMP/setup-keep.json" "$TMP/state/setup.json"
pass "모드를 고르지 않고 연 세션에서 뒤에 고른 모드"

E2E_PASSED=1
echo "모두 통과"
