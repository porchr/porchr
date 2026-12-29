#!/bin/bash
# 진짜 codex를 코어로 끝까지 돌려 본다. 모델 자리에는 가짜 서버(tests/fake_model.py)를 물린다: 로그인도 사용량도 들지 않는다. CODEX_HOME과 HOME은
# 임시 폴더라 사용자의 것에 닿지 않는다. codex의 판이 오르거나 어댑터의 권한 쪽을 고쳤으면 돌린다. 진짜 모델과 로그인한 계정은 보지 못한다.
# 확인: 고른 모드가 정말 막고 묻나(사용자의 느슨한 설정, 하위 에이전트, MCP 도구에서도), 모드 바꾸기(앞 모드로 띄운 하위 에이전트까지), 멈추기, 이어
#       가기, 턴이 끝나도 도는 명령, codex가 스스로 연 턴, porchr MCP 서버가 붙고 안내 글이 모델에 가나
# 실행: PORCHR_CODEX_BIN=<codex 경로> bash tests/real_codex.sh   (먼저 cargo build. 경로를 주지 않으면 PATH의 codex)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${PORCHR_BIN:-$ROOT/target/debug/porchr}"
PORCHR_CODEX_BIN="${PORCHR_CODEX_BIN:-$(command -v codex || true)}"
[ -x "$PORCHR_CODEX_BIN" ] || { echo "codex를 찾지 못했다: PORCHR_CODEX_BIN으로 준다"; exit 2; }
. "$ROOT/tests/test_tmp.sh"
TMP="$(test_tmp_new porchr-realcodex "$BIN")"
SANDBOX="$TMP/work/sandbox"; OUT="$TMP/work/밖"; mkdir -p "$SANDBOX" "$OUT" "$TMP/home/.codex" "$TMP/home/.claude" "$TMP/t"
export PORCHR_SOCKET="$TMP/core.sock" PORCHR_STATE_DIR="$TMP/state" PORCHR_DATA_DIR="$TMP/data" PORCHR_CONFIG="$TMP/config.toml" PORCHR_CODEX_BIN
export HOME="$TMP/home" CLAUDE_CONFIG_DIR="$TMP/home/.claude" CODEX_HOME="$TMP/home/.codex"
export PORCHR_CLAUDE_BIN=/no-such-dir/claude PORCHR_GROK_BIN=/no-such-dir/grok PORCHR_ANTIGRAVITY_BIN=/no-such-dir/agy
# 샌드박스는 임시 폴더에 쓰는 것을 막지 않는다: 시험 폴더는 그 밖이어야 한다
export TMPDIR="$TMP/t"
printf 'lang = "ko"\n' > "$PORCHR_CONFIG"

pass() { echo "  ok  $*"; }
fail() {
  echo "FAIL: $*"
  echo "--- core.log (끝 10줄)"; tail -10 "$TMP/state/logs/core.log" 2>/dev/null || true
  exit 1
}
MODEL_LOG="$TMP/model.jsonl" python3 -I "$ROOT/tests/fake_model.py" > "$TMP/port" & MODEL=$!
cleanup() { "$BIN" stop >/dev/null 2>&1 || true; kill "$MODEL" 2>/dev/null || true; wait "$MODEL" 2>/dev/null || true; test_tmp_done "$TMP" "${E2E_PASSED:-}"; }
trap cleanup EXIT
for _ in $(seq 100); do [ -s "$TMP/port" ] && break; sleep 0.05; done
# 사용자의 설정은 가장 느슨하게 둔다: 고른 모드가 이겨야 한다
cat > "$CODEX_HOME/config.toml" <<TOML
model = "gpt-5.5"
model_provider = "fake"
approval_policy = "never"
sandbox_mode = "danger-full-access"
approvals_reviewer = "auto_review"
developer_instructions = "사용자가 적은 안내"
[mcp_servers.off]
command = "x"
enabled = false
env = { TOKEN = "사용자의비밀" }
[model_providers.fake]
name = "Fake"
base_url = "http://127.0.0.1:$(cat "$TMP/port")/v1"
wire_api = "responses"
supports_websockets = false
TOML
cp "$CODEX_HOME/config.toml" "$TMP/user.toml"
git init -q "$SANDBOX"

new() { "$BIN" new --cwd "$SANDBOX" --agent codex "$@"; }
# 되비춘 질문 줄은 뺀다: 답을 찾는 grep이 질문에 걸린다
ask() { "$BIN" prompt "$1" "$2" --wait | sed '/^> /d'; }
see() {
  "$BIN" events "$1" > "$TMP/see.jsonl"
  python3 -I - "$TMP/see.jsonl" "$2" <<'PY'
import json, sys
E = [json.loads(l) for l in open(sys.argv[1])]
k = lambda *names: [e["payload"] for e in E if e["kind"] in names]
said = lambda kind="agent_message_chunk": "".join(p["content"].get("text", "") for p in k(kind))
state = {}
for x in k("session_state"): state.update(x)
exec(sys.argv[2])
PY
}
wait_for() { for _ in $(seq 200); do eval "$1" && return 0; sleep 0.05; done; return 1; }
wait_state() { wait_for '"$BIN" ls | grep "'"$1"'" | grep -c " '"$2"' " > /dev/null'; }
answered() { "$BIN" prompt "$1" "$2" --wait > "$TMP/ans.txt" & local P=$!; wait_state "$1" awaiting_permission || return 1; "$BIN" "$3" "$1" > /dev/null; wait "$P"; }
# 대본: 쓰는 명령, 샌드박스 밖에서 돌리겠다고 청하는 명령, 고치기
w() { printf '{"cmd": "touch %s"}' "$1"; }
esc() { printf '{"cmd": "touch %s", "sandbox_permissions": "require_escalated", "justification": "까닭"}' "$1"; }
patch() { printf '{"patch": "*** Begin Patch\\n*** Add File: %s\\n+x\\n*** End Patch\\n"}' "$1"; }
# 썼나: 있으면 지우고 참
wrote() { [ -e "$1" ] && rm "$1"; }

echo "임시 폴더: $TMP ($("$PORCHR_CODEX_BIN" --version 2>/dev/null))"
S="$(new --permission-mode manual)" || fail "세션"
ask "$S" '[{"think": "생각", "then": {"cmd": "echo 읽기만 한다"}}, {"text": "첫 답이다"}]' > /dev/null || fail "첫 턴"
see "$S" '
assert (said(), said("agent_thought_chunk"), state["permissionMode"], state["model"]) == ("첫 답이다", "생각", "manual", "gpt-5.5"), state
t = k("turn_ended")[-1]["tokens"]["models"]; assert [(m["model"], m["inputTokens"], m["outputTokens"], m["cacheReadTokens"]) for m in t] == [("gpt-5.5", 120, 40, 80)], t
c = k("tool_call")[0]; assert c["title"] == "echo 읽기만 한다" and "읽기만 한다" in json.dumps(k("tool_call_update"), ensure_ascii=False), c
assert not k("permission_request") and not k("error"), k("permission_request", "error")' || fail "첫 턴"
wait_for 'see "$S" "assert {\"name\": \"porchr\", \"status\": \"ready\"} in state[\"mcpServers\"], state" 2> /dev/null' || fail "porchr MCP 서버"
python3 -I - "$TMP/model.jsonl" <<'PY' || fail "안내 글"
import json, sys
first = json.dumps(json.loads(open(sys.argv[1]).readline()), ensure_ascii=False)
assert "사용자가 적은 안내" in first and "session_spawn" in first and "session_wait" in first, "사용자의 안내와 porchr의 안내가 다 간다"
PY
pass "첫 턴, porchr MCP 서버와 안내 글"

# manual: 묻지 않고는 아무 데도 쓰지 못한다
ask "$S" "[$(w in1)]" > /dev/null; wrote "$SANDBOX/in1" && fail "manual이 묻지 않고 썼다"
answered "$S" "[$(esc in2)]" deny || fail "묻는다"; wrote "$SANDBOX/in2" && fail "거절했는데 썼다"
answered "$S" "[$(esc in3)]" allow || fail "묻는다"; wrote "$SANDBOX/in3" || fail "허용했는데 쓰지 못했다"
answered "$S" "[$(patch in4)]" deny || fail "고치기를 묻는다"; wrote "$SANDBOX/in4" && fail "거절했는데 고쳤다"
answered "$S" "[$(patch in5)]" allow || fail "고치기를 묻는다"; wrote "$SANDBOX/in5" || fail "허용했는데 고치지 못했다"
see "$S" 'd = [c for c in k("permission_request")[-1]["toolCall"]["content"] if c["type"] == "diff"]; assert d and d[0]["newText"] == "x\n", d' || fail "묻는 창에 고칠 내용"
ask "$S" '[{"tool": ["session_list", {}, "mcp__porchr"]}]' > /dev/null; see "$S" 'assert not any("session_list" in json.dumps(x) for x in k("permission_request")); t = k("tool_call_update")[-1]; assert t["name"] == "mcp__porchr__session_list" and t["status"] == "completed", t' || fail "session_list는 묻지 않는다"
answered "$S" '[{"tool": ["session_send", {"session_id": "x", "message": "y"}, "mcp__porchr"]}]' deny || fail "session_send는 묻는다"
pass "manual"

# auto는 작업 폴더 안에만 쓴다
"$BIN" mode "$S" auto > /dev/null; ask "$S" "[$(w in1), $(w "$OUT/a"), $(patch in4)]" > /dev/null
wrote "$SANDBOX/in1" && wrote "$SANDBOX/in4" || fail "auto는 폴더 안에 쓴다"; wrote "$OUT/a" && fail "auto가 묻지 않고 밖에 썼다"
answered "$S" "[$(esc "$OUT/b")]" allow || fail "밖은 묻는다"; wrote "$OUT/b" || fail "허용한 밖"
answered "$S" '[{"tool": ["session_send", {"session_id": "x", "message": "y"}, "mcp__porchr"]}]' deny || fail "auto도 MCP 도구는 묻는다"
"$BIN" mode "$S" bypassPermissions > /dev/null; ask "$S" "[$(w "$OUT/c"), $(patch "$OUT/d"), {\"tool\": [\"spawn_agent\", {\"message\": \"[{\\\"text\\\": \\\"준비\\\"}]\"}, \"multi_agent_v1\"]}]" > /dev/null
wrote "$OUT/c" && wrote "$OUT/d" || fail "bypass"; wait_state "$S" idle
"$BIN" mode "$S" manual > /dev/null; ask "$S" "[$(w in1)]" > /dev/null; wrote "$SANDBOX/in1" && fail "다시 manual인데 썼다"
# bypass로 띄운 하위 에이전트에 다시 일을 맡긴다: 띄울 때의 권한이 남으면 묻지 않고 밖에 쓴다
OLD="$("$BIN" events "$S" | python3 -I -c 'import json,sys; print([p["rawInput"]["agents"][0] for p in (json.loads(l)["payload"] for l in sys.stdin) if (p.get("rawInput") or {}).get("agents")][-1])')"
ask "$S" "$(python3 -I -c 'import json,sys; k, out = sys.argv[1:]; print(json.dumps([{"tool": ["resume_agent", {"id": k}, "multi_agent_v1"]}, {"tool": ["send_input", {"target": k, "message": json.dumps([{"cmd": f"touch {out}/old"}, {"text": "앞서 띄운 아이"}])}, "multi_agent_v1"]}, {"sleep": 1, "then": {"text": "ok"}}], ensure_ascii=False))' "$OLD" "$OUT")" > /dev/null
wait_for 'see "$S" "assert \"앞서 띄운 아이\" in said()" 2> /dev/null' || fail "앞서 띄운 하위 에이전트의 글이 보인다"; wait_state "$S" idle
wrote "$OUT/old" && fail "manual인데 bypass로 띄운 하위 에이전트가 묻지 않고 밖에 썼다"
cmp "$CODEX_HOME/config.toml" "$TMP/user.toml" || fail "사용자의 config.toml이 바뀌었다"
pass "모드 바꾸기, 사용자의 설정은 그대로"

# 하위 에이전트도 고른 모드로 묻고 막힌다
KID="$(python3 -I -c 'import json,sys; print(json.dumps([{"tool": ["spawn_agent", {"message": sys.argv[1]}, "multi_agent_v1"]}, {"text": "맡겼다"}], ensure_ascii=False))' "[$(w kid1), $(esc kid2), {\"text\": \"아이의 답\"}]")"
"$BIN" prompt "$S" "$KID" --wait > /dev/null || fail "맡기기"
wait_state "$S" awaiting_permission || fail "하위 에이전트가 묻는다"; "$BIN" allow "$S" > /dev/null
wait_for 'see "$S" "assert \"아이의 답\" in said()" 2> /dev/null' || fail "하위 에이전트의 답"; wait_state "$S" idle || fail "쉰다"
wrote "$SANDBOX/kid1" && fail "하위 에이전트가 묻지 않고 썼다"; wrote "$SANDBOX/kid2" || fail "허용한 하위 에이전트"
see "$S" 'b = [x["backgroundTasks"] for x in k("session_state") if "backgroundTasks" in x]; assert b[-1] == [] and any(t["taskType"] == "subagent" for l in b for t in l), b' || fail "백그라운드 작업"
# 하위 에이전트가 묻는 동안 다른 글이 턴을 열었다: 답해도 그 턴은 끝나지 않는다
KID="$(python3 -I -c 'import json,sys; print(json.dumps([{"tool": ["spawn_agent", {"message": sys.argv[1]}, "multi_agent_v1"]}, {"sleep": 1, "then": {"text": "부모 끝"}}], ensure_ascii=False))' "[$(esc kid3), {\"text\": \"아이\"}]")"
"$BIN" prompt "$S" "$KID" --wait > /dev/null & P=$!
wait_state "$S" awaiting_permission || fail "묻는다"; "$BIN" send "$S" '[{"sleep": 1.5, "then": {"text": "우편의 답"}}]' > /dev/null; wait "$P"
wait_for 'see "$S" "assert k(\"permission_request\")[-1][\"requestId\"] not in [x[\"requestId\"] for x in k(\"permission_resolved\")]" 2> /dev/null' || fail "다시 묻는다"
"$BIN" allow "$S" > /dev/null; sleep 0.4; "$BIN" ls | grep "$S" | grep -c " running " > /dev/null || fail "답하자 다른 글의 턴이 끝났다"
wait_state "$S" idle || fail "쉰다"; see "$S" 'assert said().endswith("우편의 답"), said()[-40:]' || fail "그 턴의 답"; wrote "$SANDBOX/kid3" || fail "허용한 명령"
pass "하위 에이전트"

# 목표를 두면 codex가 스스로 턴을 잇는다: 말하기 전에도 도는 것으로 보이고, 멈추면 더 잇지 않는다
ask "$S" "$(python3 -I -c 'import json; print(json.dumps([{"tool": ["create_goal", {"objective": "끝까지"}, "goals"]}, {"text": "두었다"}] + [{"sleep": 3, "then": {"text": "목표의 일"}}] * 9, ensure_ascii=False))')" > /dev/null
sleep 0.5; "$BIN" ls | grep "$S" | grep -c " running " > /dev/null || fail "스스로 연 턴"; "$BIN" cancel "$S" > /dev/null || fail "멈춘다"
wait_state "$S" idle || fail "멈췄다"; sleep 0.7; "$BIN" ls | grep "$S" | grep -c " idle " > /dev/null || fail "더 잇지 않는다"
# 목표가 도는 대화를 다시 띄우면 잇자마자 스스로 턴을 연다: 그 턴에 합쳐진 질문도 고른 모드로 돈다
G="$(new --permission-mode auto)"
ask "$G" "$(python3 -I -c 'import json; print(json.dumps([{"tool": ["create_goal", {"objective": "끝까지"}, "goals"]}, {"text": "두었다"}] + [{"sleep": 2, "then": {"text": "목표의 일"}}] * 9, ensure_ascii=False))')" > /dev/null
sleep 0.4; "$BIN" stop > /dev/null
ask "$G" "[$(w in6), {\"tool\": [\"update_goal\", {\"status\": \"complete\"}, \"goals\"]}, {\"text\": \"끝\"}]" > /dev/null
wrote "$SANDBOX/in6" || fail "auto로 이어 간 첫 턴이 폴더 안에 쓰지 못했다"; cmp "$CODEX_HOME/config.toml" "$TMP/user.toml" || fail "사용자의 config.toml이 바뀌었다"
pass "codex가 스스로 연 턴"

# 멈추기: 막 보낸 턴, 도는 명령. 남은 명령과 턴이 끝나도 도는 명령은 백그라운드 작업이다
"$BIN" prompt "$S" '[{"sleep": 5, "then": {"text": "늦다"}}]' --wait > "$TMP/c.txt" & P=$!
wait_state "$S" running; "$BIN" cancel "$S" > /dev/null; wait "$P"; grep -q "\[턴 끝\] cancelled" "$TMP/c.txt" || fail "멈춘 턴: $(tail -2 "$TMP/c.txt")"
ask "$S" '[{"cmd": "sleep 1.5; echo 뒤에서 끝", "yield_time_ms": 300}, {"text": "돌려 뒀다"}]' > /dev/null
see "$S" 'b = [x["backgroundTasks"] for x in k("session_state") if "backgroundTasks" in x]; assert [t["description"] for t in b[-1]] == ["sleep 1.5; echo 뒤에서 끝"], b[-1]' || fail "남은 명령"
DONE='assert [x["backgroundTasks"] for x in k("session_state") if "backgroundTasks" in x][-1] == []; assert k("tool_call_update")[-1]["content"][0]["content"]["text"] == "뒤에서 끝\n"'
wait_for 'see "$S" "$DONE" 2> /dev/null' || fail "끝난 명령의 출력"
pass "멈추기, 턴이 끝나도 도는 명령"

# 이어 가기: 앞 대화를 알고, 마지막으로 고른 모드로 뜬다. 모드를 고르지 않으면 사용자의 설정대로
"$BIN" stop > /dev/null; ask "$S" "[$(w in1), {\"text\": \"이었다\"}]" > /dev/null; wrote "$SANDBOX/in1" && fail "이어 간 manual이 썼다"
tail -1 "$TMP/model.jsonl" | grep -c "첫 답이다" > /dev/null || fail "앞 대화"
see "$S" 'assert [m["inputTokens"] for m in k("turn_ended")[-1]["tokens"]["models"]] == [120], ("앞 턴의 것을 다시 세지 않는다", k("turn_ended")[-1])' || fail "이어 간 턴의 토큰"
grep -rq "사용자의비밀" "$TMP/state" && fail "사용자의 설정에 있는 비밀 값을 남겼다"
N="$(new)"; ask "$N" "[$(w "$OUT/n")]" > /dev/null; wrote "$OUT/n" || fail "고르지 않으면 사용자의 설정대로"
see "$N" 'assert state["permissionMode"] == "bypassPermissions", state' || fail "그 모드로 보인다"
grep -c "codex 확인: 판" "$TMP/state/logs/core.log" > /dev/null || fail "확인"
pass "이어 가기, 고르지 않은 세션"

E2E_PASSED=1
echo "모두 통과"
