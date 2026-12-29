#!/bin/bash
# 가짜 Codex CLI(tests/fake_codex.py)로 코어를 끝까지 돌려 본다. 사용량이 들지 않는다. 다른 e2e와 서로 기대지 않는다 (같이 돌려도 된다).
# 확인: 여는 차례와 넘기는 것(사용자의 config.toml은 고치지 않는다), 고른 권한 모드가 턴마다 간다, 묻는 것 넷(명령·고치기·MCP 도구·질문), 모드
#       바꾸기, 멈추기(막 보낸 턴도), 턴이 끝나도 도는 명령과 하위 에이전트, 이어 가기, 토큰·사용률, 로그인·모델 확인, [codex] 설정
# 실행: bash tests/e2e_codex.sh   (먼저 cargo build. 다른 바이너리로 돌리려면 PORCHR_BIN=…)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${PORCHR_BIN:-$ROOT/target/debug/porchr}"
. "$ROOT/tests/test_tmp.sh"
TMP="$(test_tmp_new porchr-codex "$BIN")"
SANDBOX="$TMP/sandbox"; mkdir -p "$SANDBOX" "$TMP/home/.codex" "$TMP/home/.claude"
export PORCHR_SOCKET="$TMP/core.sock" PORCHR_STATE_DIR="$TMP/state" PORCHR_DATA_DIR="$TMP/data" PORCHR_CONFIG="$TMP/config.toml"
export HOME="$TMP/home" CLAUDE_CONFIG_DIR="$TMP/home/.claude" CODEX_HOME="$TMP/home/.codex"
export PORCHR_CLAUDE_BIN="$ROOT/tests/fake_claude.py" PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl"
export PORCHR_GROK_BIN=/no-such-dir/grok PORCHR_ANTIGRAVITY_BIN=/no-such-dir/agy PORCHR_CODEX_BIN="$ROOT/tests/fake_codex.py" FAKE_CODEX_DIR="$TMP/codex"
unset PORCHR_TEST_ACP_BIN
export OPENAI_API_KEY=fake-key CODEX_API_KEY=fake-key CODEX_THREAD_ID=outer CLAUDECODE=1 HERDR_PANE_ID=fake TMUX=/tmp/fake,1,0
mkdir -p "$FAKE_CODEX_DIR"
printf 'lang = "ko"\n' > "$PORCHR_CONFIG"
USER_CONF="$CODEX_HOME/config.toml"

pass() { echo "  ok  $*"; }
fail() {
  echo "FAIL: $*"
  echo "--- core.log (끝 20줄)"; tail -20 "$TMP/state/logs/core.log" 2>/dev/null || true
  exit 1
}
cleanup() { "$BIN" stop >/dev/null 2>&1 || true; test_tmp_done "$TMP" "${E2E_PASSED:-}"; }
trap cleanup EXIT

new() { "$BIN" new --cwd "$SANDBOX" --agent codex "$@"; }
# 되비춘 질문 줄은 뺀다: 답을 찾는 grep이 질문에 걸린다
ask() { "$BIN" prompt "$1" "$2" --wait | sed '/^> /d'; }
see() {
  "$BIN" events "$1" > "$TMP/see.jsonl"
  python3 -I - "$TMP/see.jsonl" "$2" <<'PY'
import json, sys
E = [json.loads(l) for l in open(sys.argv[1])]
k = lambda *names: [e["payload"] for e in E if e["kind"] in names]
kinds = [e["kind"] for e in E]
said = lambda kind="agent_message_chunk": "".join(p["content"].get("text", "") for p in k(kind))
state = {}
for x in k("session_state"): state.update(x)
exec(sys.argv[2])
PY
}
# 가짜 codex가 받은 것 (r: 종류마다의 목록, turns: 받은 질문의 설정, prompts: 받은 질문)
got() {
  python3 -I - "$FAKE_CODEX_DIR/requests.jsonl" "$1" <<'PY'
import json, sys
L = [json.loads(l) for l in open(sys.argv[1])]
r = lambda kind: [x["v"] for x in L if x["kind"] == kind]
opened = {x["pid"] for x in L if x["kind"] in ("thread/start", "thread/resume")}
talk = [x["v"] for x in L if x["kind"] == "start" and x["pid"] in opened]
turns = r("turn/start")
prompts = ["".join(b.get("text", "") for b in t["input"]) for t in turns]
mode = lambda t: (t.get("approvalPolicy"), t.get("approvalsReviewer"), (t.get("sandboxPolicy") or {}).get("type"))
MANUAL, AUTO, BYPASS = ("on-request", "user", "readOnly"), ("on-request", "user", "workspaceWrite"), ("never", "user", "dangerFullAccess")
exec(sys.argv[2])
PY
}
wait_for() { for _ in $(seq 150); do eval "$1" && return 0; sleep 0.05; done; return 1; }
wait_state() { wait_for '"$BIN" ls | grep "'"$1"'" | grep -c " '"$2"' " > /dev/null'; }
# 물으면 답하고(allow·deny) 턴 끝을 기다린다. 묻지 않으면 실패
answered() { "$BIN" prompt "$1" "$2" --wait > "$TMP/ans.txt" & local P=$!; wait_state "$1" awaiting_permission || return 1; "$BIN" "$3" "$1" > /dev/null; wait "$P"; }

echo "임시 폴더: $TMP"
# ── 첫 턴: 여는 차례, 넘긴 것, 토큰, 모델. 사용자의 developer_instructions는 porchr의 안내 글 앞에 그대로 있다
printf 'developer_instructions = "사용자의 글"\napproval_policy = "never"\nsandbox_mode = "danger-full-access"\napprovals_reviewer = "auto_review"\n[mcp_servers.x.env]\nTOKEN = "비밀값"\n' > "$USER_CONF"
cp "$USER_CONF" "$TMP/user.toml"
S="$(new --permission-mode manual)" || fail "codex 세션을 만든다"
ask "$S" "say 안녕하세요" | grep -c "안녕하세요" > /dev/null || fail "첫 턴"
ask "$S" "say 둘" > /dev/null || fail "둘째 턴"
got '
assert talk == [{"argv": ["app-server"], "keys": ["CODEX_HOME"]}], talk
i = r("initialize")[-1]
assert i["clientInfo"]["name"] == "porchr" and not i["capabilities"].get("experimentalApi"), i
t = r("thread/start")[0]
assert (t["approvalPolicy"], t["approvalsReviewer"], t["sandbox"]) == ("on-request", "user", "read-only"), t
p = t["config"]["mcp_servers"]["porchr"]
assert p["tools"]["session_list"] == {"approval_mode": "approve"} and "session_spawn" not in p["tools"] and p["tool_timeout_sec"] >= 1500, p
d = t["developerInstructions"]
assert d.startswith("사용자의 글\n\n") and "session_spawn" in d, d
assert [mode(x) for x in turns] == [MANUAL] * 2, turns' || fail "띄울 때 넘긴 것"
see "$S" '
l = k("agent_launch")[0]
assert {"OPENAI_API_KEY", "CODEX_API_KEY", "CODEX_THREAD_ID"} <= set(l["envRemoved"]) and "session_list" in l["mcpServers"][0]["allowedTools"], l
assert said() == "안녕하세요둘", said()
t = [x["tokens"]["models"] for x in k("turn_ended")]
assert [[(x["model"], x["inputTokens"], x["outputTokens"], x["cacheReadTokens"]) for x in m] for m in t] == [[("gpt-big", 60, 20, 40)]] * 2, ("턴마다 그 턴의 몫", t)
assert [(x["used"], x["size"]) for x in k("usage_update")][-1] == (120, 272000), k("usage_update")
assert (state["model"], state["modelName"], state["agentVersion"], state["effort"]["level"], state["permissionMode"], state["login"]) == ("gpt-big", "GPT-Big", "0.180.0", "medium", "manual", "subscription"), state
assert state["mcpServers"] == [{"name": "porchr", "status": "ready"}], state
m = {x["value"]: (x["displayName"], x["effortLevels"]) for x in k("available_models")[-1]["models"]}
assert m == {"gpt-big": ("GPT-Big", ["low", "medium", "high", "xhigh"]), "gpt-small": ("GPT-Small", ["low", "medium", "high"])}, m
u = k("rate_limit")[-1]
assert (u["fiveHour"], u["sevenDay"], u["windows"][0]["resetsAt"]) == (0.42, 0.07, 1900000000), u
assert not k("agent_output"), k("agent_output")' || fail "첫 두 턴의 이벤트"
cmp "$USER_CONF" "$TMP/user.toml" || fail "사용자의 config.toml을 고쳤다"
pass "첫 턴: 여는 차례, 토큰, 모델, 사용률"

# ── manual은 명령·고치기·MCP 도구를 묻는다. 거절해도 턴은 이어지고, 거절한 것은 돌지 않는다
answered "$S" "in" allow || fail "manual이면 묻는다: $("$BIN" ls)"; grep -q "했다" "$TMP/ans.txt" || fail "허용"
answered "$S" "in" deny || fail "다시 묻는다"; grep -q "하지 않았다" "$TMP/ans.txt" || fail "거절: $(cat "$TMP/ans.txt")"
answered "$S" "patch" allow || fail "고치기를 묻는다"; answered "$S" "patch" deny || fail "고치기를 다시 묻는다"
got 'assert r("ran") == ["touch a.txt", "patch"], r("ran"); assert [x["result"]["decision"] for x in r("answer")] == ["accept", "decline", "accept", "decline"], r("answer")' || fail "거절한 것은 돌지 않는다"
see "$S" '
p = k("permission_request")
assert p[0]["toolCall"]["title"] == "touch a.txt" and p[0]["toolCall"]["rawInput"]["command"] == "touch a.txt" and p[0]["toolCall"]["rawInput"]["reason"] == "쓸 까닭", p[0]
assert [o["kind"] for o in p[0]["options"]] == ["allow_once", "allow_always", "reject_once"], p[0]["options"]
d = [c for c in p[2]["toolCall"]["content"] if c["type"] == "diff"]
assert [(c["path"].split("/")[-1], c.get("oldText"), c["newText"]) for c in d] == [("새것.txt", None, "하나\n"), ("있던것.txt", "앞\n옛\n뒤\n", "앞\n새\n뒤\n")], ("묻는 창에 고칠 내용이 있다", d)
tools = {}
for e in E:
    if e["kind"] in ("tool_call", "tool_call_update"): tools.setdefault(e["payload"]["toolCallId"], []).append(e["payload"].get("status"))
assert [v[-1] for v in tools.values()] == ["completed", "failed", "completed", "failed"], tools' || fail "묻는 창의 내용"
ask "$S" "mcp session_list" | grep -c "불렀다" > /dev/null || fail "session_list는 묻지 않는다"
answered "$S" "mcp session_spawn" deny || fail "session_spawn은 묻는다"
answered "$S" "mcp-other session_list" allow || fail "다른 서버의 session_list는 묻는다"
got 'a = [x["result"]["action"] for x in r("answer") if "elicitation" in x["method"]]; assert a == ["decline", "accept"], a' || fail "MCP 도구의 답"
see "$S" 'p = k("permission_request")[-1]["toolCall"]; assert (p["name"], p["rawInput"]) == ("mcp__other__session_list", {"a": 1}), p; assert "도구의 답" in json.dumps(k("tool_call_update"), ensure_ascii=False)' || fail "MCP 도구를 묻는 창"
pass "manual은 묻는다: 명령, 고치기, MCP 도구"

# 질문 도구, 생각, 계획, 다시 잇기, 압축
"$BIN" prompt "$S" "ask" --wait > "$TMP/q.txt" & P=$!
wait_state "$S" awaiting_permission || fail "질문"
"$BIN" answer "$S" 파랑 > /dev/null || fail "질문에 답한다"; wait "$P"; grep -q '답: {"color": {"answers": \["파랑"\]}}' "$TMP/q.txt" || fail "질문의 답: $(cat "$TMP/q.txt")"
ask "$S" "think" > /dev/null; ask "$S" "plan" > /dev/null; ask "$S" "retry" > /dev/null; ask "$S" "/compact" > /dev/null
see "$S" '
assert said("agent_thought_chunk") == "깊은 생각", said("agent_thought_chunk")
assert [(x["content"], x["status"]) for x in k("plan")[-1]["entries"]] == [("하나", "completed"), ("둘", "in_progress")], k("plan")
o = [(x["source"], x.get("text")) for x in k("agent_output")]
assert ("error", "Reconnecting... 1/5: stream closed") in o and "contextCompaction" in [s for s, _ in o], o
assert k("available_commands_update")[-1]["availableCommands"][0]["name"] == "compact"
assert k("turn_ended")[-1]["stopReason"] == "end_turn", k("turn_ended")[-1]' || fail "생각, 계획, 다시 잇기, 압축"
"$BIN" ls --json 2>/dev/null | grep -c '"compactions":1' > /dev/null || "$BIN" events "$S" | grep -c contextCompaction > /dev/null || fail "압축을 센다"
pass "질문, 생각, 계획, 압축"

# ── 모드 바꾸기: 다시 띄워서. 이미 띄운 하위 에이전트는 띄울 때의 권한으로 도니 도는 프로세스에서는 바꾸지 않는다. 사용자 설정이 더 느슨해도 고른 모드로 돈다
starts() { got 'print(len(talk))'; }
BEFORE="$(starts)"
"$BIN" mode "$S" auto > /dev/null || fail "auto로"
ask "$S" "in" | grep -c "했다" > /dev/null || fail "auto는 작업 폴더 안을 묻지 않는다"; ask "$S" "patch" > /dev/null || fail "고치기도"
answered "$S" "out" deny || fail "auto도 작업 폴더 밖은 묻는다"
got 'assert [mode(x) for x in turns][-3:] == [AUTO] * 3, turns[-3:]' || fail "auto로 보낸 것"
"$BIN" prompt "$S" "slow" --wait > "$TMP/t.txt" & P=$!
wait_state "$S" running || fail "도는 중"
"$BIN" mode "$S" manual > "$TMP/busy.txt" 2>&1 && fail "턴 중에는 바꾸지 않는다"
grep -q "턴이 끝난 뒤" "$TMP/busy.txt" || fail "까닭: $(cat "$TMP/busy.txt")"
"$BIN" cancel "$S" > /dev/null; wait "$P"; see "$S" 'assert state["permissionMode"] == "auto", state' || fail "거절한 바꾸기는 보이지 않는다"
"$BIN" mode "$S" > /dev/null || fail "차례의 다음"; see "$S" 'assert state["permissionMode"] == "manual", state' || fail "auto의 다음은 manual (bypass는 건너뛴다)"
answered "$S" "in" allow || fail "다시 묻는다"
"$BIN" mode "$S" bypassPermissions > /dev/null || fail "bypass로"; ask "$S" "out" | grep -c "했다" > /dev/null || fail "bypass는 묻지 않는다"; ask "$S" "mcp session_spawn" | grep -c "불렀다" > /dev/null || fail "MCP 도구도"
got 'assert mode(turns[-1]) == BYPASS, turns[-1]' || fail "bypass로 보낸 것"
[ "$(starts)" = "$((BEFORE + 3))" ] || fail "바꿀 때마다 다시 띄운다: $BEFORE → $(starts)"
got 'assert len({t["threadId"] for t in turns}) == 1, "같은 대화"' || fail "같은 대화를 잇는다"
"$BIN" mode "$S" manual > /dev/null
pass "모드 바꾸기"

# ── 멈추기: 도는 턴, 막 보낸 턴(codex가 아직 시작하지 않아 바로 멈추면 거절한다), 묻는 중인 턴
ask "$S" "say 준비" > /dev/null
for WORD in slow out; do
  "$BIN" prompt "$S" "$WORD" --wait > "$TMP/c.txt" & P=$!
  [ "$WORD" = slow ] && { wait_state "$S" running || fail "도는 중"; } || { wait_state "$S" awaiting_permission || fail "묻는 중"; }
  "$BIN" cancel "$S" > /dev/null; wait "$P"; grep -q "\[턴 끝\] cancelled" "$TMP/c.txt" || fail "멈춘 턴 ($WORD): $(tail -3 "$TMP/c.txt")"
done
ask "$S" "say 다시" | grep -c "다시" > /dev/null || fail "멈춘 뒤의 턴"
got 'i = r("turn/interrupt"); assert len(i) == 3 and all(x["threadId"] and x["turnId"] for x in i), ("시작한 뒤에 한 번씩만 보낸다", i)' || fail "멈추기를 보낸 때"
pass "멈추기"

# ── 턴이 끝나도 도는 명령: 백그라운드 작업으로 보이고, 끝나면 그 도구 호출에 출력이 온다
"$BIN" prompt "$S" "bg 1.2" --wait > "$TMP/bg.txt"; grep -q "돌려 뒀다" "$TMP/bg.txt" || fail "턴은 바로 끝난다"
see "$S" 'b = [x["backgroundTasks"] for x in k("session_state") if "backgroundTasks" in x]; assert [(t["taskType"], t["description"]) for t in b[-1]] == [("command", "serve")], b; at = [i for i, e in enumerate(E) if "backgroundTasks" in e["payload"]][-1]; assert "turn_ended" in kinds[at:], "턴 끝보다 먼저 알린다"' || fail "남은 명령"
wait_for '"$BIN" events "$S" | grep -c "뒤에서 끝났다" > /dev/null' || fail "끝난 명령의 출력"
wait_state "$S" idle || fail "쉬는 세션으로 돌아온다"
see "$S" 'b = [x["backgroundTasks"] for x in k("session_state") if "backgroundTasks" in x]; assert b[-1] == [], b; t = [x for x in k("tool_call_update") if "뒤에서 끝났다" in json.dumps(x, ensure_ascii=False)][-1]; assert t["status"] == "completed", t' || fail "끝난 명령"
# 하위 에이전트: 부모의 턴이 끝난 뒤에 묻는다. 답할 수 있고, 한 일은 그것을 띄운 도구 호출 안에 보인다
touch "$FAKE_CODEX_DIR/hold"; "$BIN" prompt "$S" "agent" --wait > /dev/null || fail "맡기는 턴"
see "$S" 'b = [x["backgroundTasks"] for x in k("session_state") if "backgroundTasks" in x]; assert [t["taskType"] for t in b[-1]] == ["subagent"], b' || fail "도는 하위 에이전트"
"$BIN" mode "$S" auto > "$TMP/kid.txt" 2>&1 && fail "하위 에이전트가 도는 동안은 바꾸지 않는다"
grep -q "뒤에서 도는 일 1개" "$TMP/kid.txt" || fail "까닭: $(cat "$TMP/kid.txt")"
rm "$FAKE_CODEX_DIR/hold"
wait_state "$S" awaiting_permission || fail "하위 에이전트가 묻는다"
"$BIN" allow "$S" > /dev/null; wait_for '"$BIN" events "$S" | grep -c "말: 했다" > /dev/null' || fail "하위 에이전트의 글"
wait_state "$S" idle || fail "쉬는 세션으로"
see "$S" '
spawn = [x for x in k("tool_call") if "밖에 써라" in json.dumps(x, ensure_ascii=False)][-1]["toolCallId"]
inner = [x for x in k("tool_call", "agent_message_chunk") if (x.get("_meta") or {}).get("porchr", {}).get("parentToolCallId") == spawn]
assert [x.get("title") or x["content"]["text"] for x in inner][0] == "touch /outside/kid" and "아이의 말: 했다" in "".join(x["content"]["text"] for x in inner if "content" in x and isinstance(x["content"], dict)), inner
b = [x["backgroundTasks"] for x in k("session_state") if "backgroundTasks" in x]; assert b[-1] == [], b' || fail "하위 에이전트의 일"
pass "턴이 끝나도 도는 명령과 하위 에이전트"

# ── codex가 스스로 연 턴: 아직 말하지 않았어도 도는 것으로 보인다. 멈출 수 있고, 끝나면 쉰다
ask "$S" "goal 2" > /dev/null; wait_state "$S" running || fail "스스로 연 턴"
"$BIN" prompt "$S" "say 끼어든다" > "$TMP/in.txt" 2>&1 || true
wait_for 'see "$S" "assert said().count(\"목표의 일\") == 2" 2> /dev/null' || fail "스스로 연 턴 둘"; wait_state "$S" idle || fail "쉰다"
ask "$S" "goal 9" > /dev/null; wait_state "$S" running || fail "스스로 연 턴"; "$BIN" cancel "$S" > /dev/null || fail "말하기 전에도 멈춘다"; wait_state "$S" idle || fail "멈췄다"
ask "$S" "say 그다음" | grep -c "그다음" > /dev/null || fail "그다음 턴"
see "$S" 'assert k("turn_ended")[-2]["stopReason"] == "cancelled", k("turn_ended")[-3:]' || fail "멈춘 턴"
pass "codex가 스스로 연 턴"

# ── 이어 가기: 코어를 껐다 켜도 같은 대화를, 고른 모드·모델·effort로
"$BIN" spec "$S" --model gpt-small --effort low > /dev/null || fail "spec 바꾸기"
"$BIN" stop > /dev/null; ask "$S" "recall" | grep -c "say 안녕하세요" > /dev/null || fail "대화를 잇는다"
got 't = r("thread/resume")[-1]; assert t["excludeTurns"] is True and (t["approvalPolicy"], t["sandbox"]) == ("on-request", "read-only"), t; assert {x["sandbox"] for x in r("thread/resume")} == {"read-only", "workspace-write", "danger-full-access"}, "이어 갈 때는 고른 샌드박스로 연다"; assert (mode(turns[-1]), turns[-1]["model"], turns[-1]["effort"]) == (MANUAL, "gpt-small", "low"), turns[-1]' || fail "이어 갈 때 넘긴 것"
see "$S" 'assert (state["model"], state["effort"]["level"], state["permissionMode"]) == ("gpt-small", "low", "manual"), state; assert k("turn_ended")[-1]["tokens"]["models"][0]["inputTokens"] == 60, k("turn_ended")[-1]' || fail "이어 간 세션"
rm "$FAKE_CODEX_DIR"/talks/*; "$BIN" stop > /dev/null; ask "$S" "say 새면안된다" > /dev/null 2>&1 || true
see "$S" 'e = k("error")[-1]["message"]; assert "no rollout found" in e, e' || fail "없는 대화"
got 'assert not any("새면안된다" in p for p in prompts), "다른 대화로 보냈다"' || fail "없는 대화"
# 첫 글을 받아들이지 않은 대화는 기록이 없다: 다시 띄우면 새로 연다
R="$(new --permission-mode manual)"; ask "$R" "refuse" > /dev/null 2>&1 || true
see "$R" 'assert "maximum length" in k("turn_ended")[-1]["errors"][0], k("turn_ended")' || fail "받아들이지 않은 글"
"$BIN" mode "$R" auto > /dev/null; ask "$R" "say 된다" | grep -c "된다" > /dev/null || fail "첫 글이 막힌 세션이 되살아난다"
pass "이어 가기"

# ── 고른 모드를 지키지 못하면 보내지 않는다 (관리자가 승인 정책을 묶어 두었다)
touch "$FAKE_CODEX_DIR/managed"; M="$(new --permission-mode manual)"; ask "$M" "say 새면안된다" > /dev/null 2>&1 || true
got 'assert not any("새면안된다" in p for p in prompts), "보냈다"' || fail "묶인 정책"
see "$M" 'e = k("error")[-1]["message"]; assert "manual" in e and "never" in e, e' || fail "까닭"
rm "$FAKE_CODEX_DIR/managed"
# 모드를 고르지 않은 세션: codex 자기 설정대로 돌고, 실제로 도는 것을 보인다
N="$(new)"; ask "$N" "out" | grep -c "했다" > /dev/null || fail "고르지 않으면 codex 설정대로"
got 'assert mode(turns[-1]) == (None, None, None), turns[-1]; assert "sandbox" not in r("thread/start")[-1], r("thread/start")[-1]' || fail "넘기지 않는다"
see "$N" 'assert state["permissionMode"] == "bypassPermissions", state' || fail "묻지 않는데 묻는 모드로 보인다"
pass "지키지 못할 모드, 고르지 않은 세션"

# ── 한도로 끝난 턴, 이름, 확인과 로그인
ask "$N" "limit" > /dev/null 2>&1 || true
see "$N" 't = k("turn_ended")[-1]; assert t["isError"] and t["usageLimit"] and "usage limit" in t["errors"][0], t' || fail "한도"
"$BIN" rename "$N" "새 이름" > /dev/null || fail "이름"; wait_for 'got "assert r(\"thread/name/set\")[-1][\"name\"] == \"새 이름\"" 2> /dev/null' || fail "이름을 codex에도 알린다"
grep -q "codex 확인: 판 0.180.0, 로그인 true, 모델 2개" "$TMP/state/logs/core.log" || fail "확인"
"$BIN" stop > /dev/null; touch "$FAKE_CODEX_DIR/logged-out"
ask "$N" "say 새면안된다" > /dev/null 2>&1 || true
see "$N" 'e = k("error")[-1]["message"]; assert "porchr login --agent codex" in e, e' || fail "로그인 안 됨"
got 'assert not any("새면안된다" in p for p in prompts), "로그인하지 않았는데 보냈다"' || fail "로그인 안 됨"
wait_for 'grep -q "codex 확인: 판 0.180.0, 로그인 false" "$TMP/state/logs/core.log"' || fail "로그인 안 됨 확인"
"$BIN" login --agent codex --device-auth > "$TMP/login.txt" 2>&1 || fail "porchr login: $(cat "$TMP/login.txt")"
got 'assert r("login") == [{"argv": ["login", "--device-auth"], "keys": ["CODEX_HOME"]}], r("login")' || fail "넘긴 것"
ask "$N" "say 둘" | grep -c "둘" > /dev/null || fail "로그인한 뒤 같은 세션"
grep -rq "someone@example.com\|비밀 회사\|fake-host\|비밀값" "$TMP/state" && fail "계정이나 기기 이름, 사용자의 비밀 값을 남겼다"
# 터미널에서 연 대화는 이어받지 못한다: id와 폴더를 주면 된다고 하지 않는다
for what in "agent-sessions --agent codex" "new --agent codex --agent-session 01a2ba50-ddc6-7650-868c-c7759a7dd7c3 --cwd $SANDBOX"; do
  "$BIN" $what > "$TMP/adopt.txt" 2>&1 && fail "이어받기는 거절한다: $what"
  grep -q "Codex의 대화는 이어받지 못한다" "$TMP/adopt.txt" || fail "이어받지 못하는 까닭: $(cat "$TMP/adopt.txt")"
done
pass "한도, 이름, 확인과 로그인, 이어받기는 거절"

# ── 설정, 처음 실행 답, sub. auto에는 사용자의 [sandbox_workspace_write]가 그대로 든다
"$BIN" stop > /dev/null
printf '[sandbox_workspace_write]\nwritable_roots = ["/extra"]\nnetwork_access = true\n' > "$USER_CONF"; cp "$USER_CONF" "$TMP/user.toml"
printf 'lang = "ko"\n[codex]\ndefault_permission_mode = "auto"\ndefault_model = "gpt-small"\ndefault_effort = "high"\npass_env = ["OPENAI_API_KEY"]\n' > "$PORCHR_CONFIG"
C="$(new)"; ask "$C" "in" > /dev/null
got 't = turns[-1]; assert (mode(t), t["model"], t["effort"]) == (AUTO, "gpt-small", "high"), t; p = t["sandboxPolicy"]; assert p["writableRoots"] == ["/extra"] and p["networkAccess"] is True, p; assert talk[-1]["keys"] == ["CODEX_HOME", "OPENAI_API_KEY"], talk[-1]' || fail "[codex] 설정"
cmp "$USER_CONF" "$TMP/user.toml" || fail "auto로 열며 사용자의 config.toml을 고쳤다"
mkdir -p "$SANDBOX/하위"; U="$("$BIN" new --cwd "$SANDBOX/하위" --parent "$C")"; ask "$U" "in" > /dev/null
got 'p = turns[-1]["sandboxPolicy"]; assert p["type"] == "workspaceWrite" and "/extra" in p["writableRoots"] and any(x.endswith("/.porchr/canvas") for x in p["writableRoots"]), p' || fail "하위 폴더의 sub는 부모의 모드로, 캔버스 폴더도 쓴다"
printf 'lang = "ko"\n' > "$PORCHR_CONFIG"; "$BIN" setup --agent codex --permission-mode bypass > /dev/null || fail "처음 실행 답"
C="$(new)"; ask "$C" "out" | grep -c "했다" > /dev/null || fail "답한 bypass로 뜬다"
"$BIN" new --cwd "$SANDBOX" --agent codex --effort 이상함 > "$TMP/eff.txt" 2>&1 && fail "모르는 effort"
grep -q "xhigh" "$TMP/eff.txt" || fail "고를 수 있는 effort: $(cat "$TMP/eff.txt")"
pass "[codex]와 처음 실행 답, sub"

E2E_PASSED=1
echo "모두 통과"
