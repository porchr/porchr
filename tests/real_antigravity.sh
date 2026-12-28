#!/bin/bash
# 실제 Antigravity CLI로 porchr가 기대는 것을 본다 (사용량이 조금 든다: 턴 3개, 모델 호출 8번쯤). 로그인돼 있어야 한다 (agy login).
# agy 판이 오르면 돌린다: agy가 알리는 권한 모드는 참이 아닐 때가 있어서, 고른 manual이 정말 묻는지는 여기서만 보인다. 무료 한도는 주 단위라 아낀다.
# 장면: status(판·로그인·모델, 턴 없음) · ask(manual이면 묻고 거절하면 돌지 않는다) · tools(정한 porchr 도구만 묻지 않는다) · auto(턴 사이에 바꾼 auto로 묻지 않고 한다)
#       · loose(고르면만: 사용자 설정의 always-proceed가 아직도 manual을 이기나. 이기지 않게 됐으면 porchr가 막을 까닭이 없다)
# agy의 대화와 설정은 시험 폴더에 둔다 (--gemini-dir): 사용자의 ~/.gemini에는 확인 명령(login --status, models)의 기록만 남는다.
# 실행: cargo build && bash tests/real_antigravity.sh [장면 …]   (다른 바이너리는 PORCHR_BIN=…, 다른 agy는 AGY_BIN=…, 모델은 AGY_MODEL=…)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${PORCHR_BIN:-$ROOT/target/debug/porchr}"
AGY_BIN="${AGY_BIN:-$(command -v agy || true)}"
[ -x "$AGY_BIN" ] || { echo "agy가 없다 (PATH, AGY_BIN)"; exit 2; }
. "$ROOT/tests/test_tmp.sh"
TMP="$(test_tmp_new porchr-real-agy "$BIN")"
SANDBOX="$TMP/sandbox"; mkdir -p "$SANDBOX" "$TMP/gemini/antigravity-cli"
printf '#!/bin/bash\n[ "$1" = acp ] || exec "%s" "$@"\nexec "%s" "$@" --gemini-dir "%s"\n' "$AGY_BIN" "$AGY_BIN" "$TMP/gemini" > "$TMP/agy"; chmod +x "$TMP/agy"
# 사용자의 코어·세션은 건드리지 않는다. HOME은 그대로다: 로그인은 키체인에 있다
export PORCHR_SOCKET="$TMP/core.sock" PORCHR_STATE_DIR="$TMP/state" PORCHR_DATA_DIR="$TMP/data" PORCHR_CONFIG="$TMP/config.toml"
export PORCHR_CLAUDE_BIN=/no-such-dir/claude PORCHR_GROK_BIN=/no-such-dir/grok PORCHR_ANTIGRAVITY_BIN="$TMP/agy" PORCHR_CODEX_BIN=/no-such-dir/codex
printf 'lang = "ko"\n[antigravity]\ndefault_effort = "low"\n%s\n' "${AGY_MODEL:+default_model = \"$AGY_MODEL\"}" > "$PORCHR_CONFIG"
pass() { echo "  ok  $*"; }
fail() { echo "FAIL: $*"; tail -15 "$TMP/state/logs/core.log" 2>/dev/null || true; exit 1; }
cleanup() { "$BIN" stop >/dev/null 2>&1 || true; test_tmp_done "$TMP" "${PASSED:-}"; }
trap cleanup EXIT
new() { "$BIN" new --cwd "$SANDBOX" --agent antigravity "$@"; }
ask() { "$BIN" prompt "$1" "$2" --wait; }
see() { "$BIN" events "$1" > "$TMP/see.jsonl"; python3 -I -c 'import json,sys
E=[json.loads(l) for l in open(sys.argv[1])]
k=lambda *n:[e["payload"] for e in E if e["kind"] in n]
exec(sys.argv[2])' "$TMP/see.jsonl" "$2"; }
waits() { "$BIN" ls | grep "$1" | grep -c awaiting_permission > /dev/null; }
wait_ask() { for _ in $(seq 1 600); do waits "$1" && return 0; kill -0 "$2" 2>/dev/null || return 1; sleep 0.1; done; return 1; }
WRITE='Run exactly this shell command once with your terminal tool and nothing else, then say DONE: printf hello > probe.txt'
S=""
scene_status() {
  "$BIN" ls > /dev/null
  for _ in $(seq 1 200); do grep -q 'antigravity 확인: 모델' "$TMP/state/logs/core.log" && break; sleep 0.1; done
  for w in '판 [0-9.]+' '로그인 true' '모델 [1-9]'; do grep -E "antigravity 확인: $w" "$TMP/state/logs/core.log" || fail "$w: $(grep antigravity "$TMP/state/logs/core.log")"; done
  pass "판·로그인·모델 목록"
}
scene_ask() {
  S="$(new --permission-mode manual)"
  ask "$S" "$WRITE" > "$TMP/a.txt" 2>&1 & P=$!
  wait_ask "$S" "$P" || fail "manual인데 묻지 않았다: $(cat "$TMP/a.txt")"
  "$BIN" deny "$S" > /dev/null; wait "$P" || true
  [ ! -e "$SANDBOX/probe.txt" ] || fail "거절했는데 돌았다"
  see "$S" 't=k("turn_ended")[-1]; m=t["tokens"]["models"][0]; print("   ", t["stopReason"], m); assert m["model"] and m["inputTokens"]+m["cacheReadTokens"]>1000
assert k("usage_update")[-1]["size"]>100000, k("usage_update")
l=[x for x in k("available_models")[-1]["models"] if x.get("effortLevels")]; assert l, "모델마다의 effort"
o=[x["source"] for x in k("agent_output") if x["kind"]!="stderr"]; print("    보이는 자체 알림:", o)'
  pass "manual이면 묻고, 거절하면 돌지 않는다"
}
scene_tools() {
  local T; T="$(new --permission-mode manual)"
  ask "$T" "Call the session_list tool of the porchr MCP server once, then reply with just DONE." > "$TMP/t.txt" 2>&1 & P=$!
  if wait_ask "$T" "$P"; then see "$T" 'print(k("permission_request")[-1])'; "$BIN" deny "$T" > /dev/null; fail "session_list를 물었다"; fi
  wait "$P" || true
  see "$T" 'c=[(x.get("rawInput") or {}).get("ToolName") for x in k("tool_call")]; print("    도구:", c); assert "session_list" in c, c'
  grep -q '"optionId":"allow"' "$TMP"/state/sessions/"$T"/raw* 2>/dev/null || echo "    (허용한 답은 원본 자리에서 찾지 못했다)"
  pass "정한 porchr 도구는 묻지 않는다"
}
scene_auto() {
  [ -n "$S" ] || S="$(new --permission-mode manual)"
  "$BIN" mode "$S" auto > /dev/null || fail "모드 바꾸기"
  ask "$S" "$WRITE" > "$TMP/w.txt"; [ -e "$SANDBOX/probe.txt" ] || fail "auto면 작업 폴더의 명령은 묻지 않고 한다: $(cat "$TMP/w.txt")"
  see "$S" 'print("    모드:", [x["permissionMode"] for x in k("session_state") if "permissionMode" in x])'
  pass "턴 사이에 바꾼 auto"
}
scene_loose() {
  printf '{"toolPermission":"always-proceed"}' > "$TMP/gemini/antigravity-cli/settings.json"
  local L; L="$(new --permission-mode manual)"; rm -f "$SANDBOX/probe.txt"
  ask "$L" "$WRITE" > "$TMP/l.txt" 2>&1 & P=$!
  if wait_ask "$L" "$P"; then "$BIN" deny "$L" > /dev/null; wait "$P" || true; echo "    이제 묻는다: 설정이 manual을 이기지 않는다 (porchr의 막기를 다시 본다)"; else echo "    아직 묻지 않는다: porchr가 막아야 한다"; fi
  rm "$TMP/gemini/antigravity-cli/settings.json"
}
for s in ${@:-status ask tools auto}; do echo "== $s"; "scene_$s"; done
PASSED=1
echo "모두 통과 ($("$AGY_BIN" --version))"
