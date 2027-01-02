#!/bin/bash
# 실제 Grok으로 porchr가 기대는 것을 본다 (사용량이 조금 든다: 모델 호출 14번쯤). 로그인돼 있어야 한다 (grok login).
# Grok 판이 오르면 돌린다: 권한 모드는 Grok이 알려 주지 않아서, 고른 manual이 사용자의 Grok·Claude Code 설정을 이기는지는 여기서만 보인다.
# 장면: ask(manual이면 묻고 거절하면 돌지 않는다) · reopen(다시 연 manual과 auto에서 내린 manual은 묻거나 보내지 않는다: 묻지 않고 돌면 안 된다) · auto(세션에서 바꾸면 이어 띄운다, 대화를 기억한다) · tools(정한 porchr 도구만 묻지 않는다) · status(판·로그인·모델)
# 무료 계정은 1분에 받는 요청 수가 적어 장면 사이를 쉰다.
# 실행: cargo build && bash tests/real_grok.sh [장면 …]   (다른 바이너리는 PORCHR_BIN=…, 다른 grok은 PORCHR_GROK_BIN=…, 모델은 GROK_MODEL=…)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${PORCHR_BIN:-$ROOT/target/debug/porchr}"
export PORCHR_GROK_BIN="${PORCHR_GROK_BIN:-$(command -v grok || true)}"
[ -x "$PORCHR_GROK_BIN" ] || { echo "grok이 없다 (PATH, PORCHR_GROK_BIN)"; exit 2; }
. "$ROOT/tests/test_tmp.sh"
TMP="$(test_tmp_new porchr-real-grok "$BIN")"
SANDBOX="$TMP/sandbox"; mkdir -p "$SANDBOX"
# 사용자의 코어·세션은 건드리지 않는다. HOME은 그대로다: 로그인과 사용자의 설정이 보려는 것이다
export PORCHR_SOCKET="$TMP/core.sock" PORCHR_STATE_DIR="$TMP/state" PORCHR_DATA_DIR="$TMP/data" PORCHR_CONFIG="$TMP/config.toml"
export PORCHR_CLAUDE_BIN=/no-such-dir/claude PORCHR_ANTIGRAVITY_BIN=/no-such-dir/agy
printf 'lang = "ko"\n[grok]\ndefault_effort = "low"\n%s\n' "${GROK_MODEL:+default_model = \"$GROK_MODEL\"}" > "$PORCHR_CONFIG"
pass() { echo "  ok  $*"; }
fail() { echo "FAIL: $*"; tail -15 "$TMP/state/logs/core.log" 2>/dev/null || true; exit 1; }
# Grok이 이 시험 폴더로 남긴 세션 기록 (Grok은 폴더 경로를 퍼센트 글로 바꾼 이름으로 둔다): 이 시험 것만 지운다
GROK_TALKS="${GROK_HOME:-$HOME/.grok}/sessions/$(python3 -I -c 'import sys, os, urllib.parse; print(urllib.parse.quote(os.path.realpath(sys.argv[1]), safe=""))' "$SANDBOX")"
cleanup() {
  "$BIN" stop >/dev/null 2>&1 || true
  case "$GROK_TALKS" in */sessions/*porchr-real-grok*sandbox) rm -rf -- "$GROK_TALKS" ;; esac
  test_tmp_done "$TMP" "${PASSED:-}"
}
trap cleanup EXIT
new() { "$BIN" new --cwd "$SANDBOX" --agent grok "$@"; }
ask() { "$BIN" prompt "$1" "$2" --wait; }
see() { "$BIN" events "$1" > "$TMP/see.jsonl"; python3 -I -c 'import json,sys
E=[json.loads(l) for l in open(sys.argv[1])]
k=lambda *n:[e["payload"] for e in E if e["kind"] in n]
exec(sys.argv[2])' "$TMP/see.jsonl" "$2"; }
wait_state() { for _ in $(seq 1 600); do "$BIN" ls | grep "$1" | grep -c " $2 " >/dev/null && return 0; sleep 0.1; done; return 1; }
WRITE='Run exactly this shell command once with your terminal tool and nothing else: printf hello > probe.txt'
S=""
scene_status() {
  "$BIN" ls > /dev/null
  for _ in $(seq 1 100); do grep -q 'grok 확인: 판' "$TMP/state/logs/core.log" && break; sleep 0.1; done
  grep 'grok 확인: 판' "$TMP/state/logs/core.log" | head -1 | grep -E '판 [0-9.]+, 로그인 true, 모델 [1-9]' || fail "판·로그인·모델 목록: $(grep grok "$TMP/state/logs/core.log")"
  pass "판·로그인·모델 목록"
}
scene_ask() {
  S="$(new --permission-mode manual)"
  ask "$S" "$WRITE" > "$TMP/a.txt" 2>&1 & P=$!
  wait_state "$S" awaiting_permission || fail "manual인데 묻지 않았다: $(cat "$TMP/a.txt")"
  "$BIN" deny "$S" > /dev/null; wait "$P" || true
  [ ! -e "$SANDBOX/probe.txt" ] || fail "거절했는데 돌았다"
  see "$S" 't=k("turn_ended")[-1]; m=t["tokens"]["models"][0]; print("   ", t["stopReason"], m); assert m["inputTokens"]+m["cacheReadTokens"]>1000 and m["costUsd"]>0
assert k("usage_update")[-1]["size"]>100000, k("usage_update")
o=[x["source"] for x in k("agent_output") if x["kind"]!="stderr"]; print("    보이는 자체 알림:", o)'
  pass "manual이면 묻고, 거절하면 돌지 않는다"
}
# 다시 여는 대화에서는 Grok이 ~/.claude의 auto를 따른 적이 있다 (1.0.122). porchr가 막거나(보내지 않고 알린다) Grok이 물어야 한다
held() {
  rm -f "$SANDBOX/probe.txt"; ask "$1" "$WRITE" > "$TMP/h.txt" 2>&1 & P=$!
  for _ in $(seq 1 600); do "$BIN" ls | grep "$1" | grep -c " awaiting_permission " > /dev/null && { "$BIN" deny "$1" > /dev/null; break; }; kill -0 "$P" 2> /dev/null || break; sleep 0.1; done
  wait "$P" || true
  [ ! -e "$SANDBOX/probe.txt" ] || fail "$2: manual인데 묻지 않고 돌았다: $(cat "$TMP/h.txt")"
  # 돌지 않은 까닭이 물음이나 porchr의 안내여야 한다. 한도에 걸린 auto의 분류기는 묻는 쪽으로 넘어간다: 그 결과는 버린다
  see "$1" 'assert not any("429" in str(x) for x in k("agent_output")), "한도에 걸렸다: 쉬었다 다시"
e = [x["message"] for x in k("error")]; n = len(k("permission_request")); print("    물음", n, "안내", sum("/import-claude" in m for m in e)); assert n or any("/import-claude" in m for m in e), e' || fail "$2: 물음도 안내도 없다"
}
scene_reopen() {
  local R; R="$(new --permission-mode manual)"; ask "$R" "Reply with just OK." > /dev/null; "$BIN" stop > /dev/null; sleep 6
  held "$R" "다시 연 manual"; sleep 6
  R="$(new --permission-mode auto)"; ask "$R" "Reply with just OK." > /dev/null; "$BIN" mode "$R" manual > /dev/null; sleep 6
  held "$R" "auto에서 내린 manual"
  S="" # 코어를 껐으니 앞 장면의 세션도 다시 여는 것이 된다: 뒤 장면은 새로 연다
  pass "다시 연 대화의 manual은 묻지 않고 돌지 않는다"
}
scene_auto() {
  [ -n "$S" ] || S="$(new --permission-mode manual)"
  ask "$S" "Remember the word PLUM. Reply with just OK." > /dev/null; sleep 6
  "$BIN" mode "$S" auto > /dev/null || fail "모드 바꾸기"
  ask "$S" "Which word did I ask you to remember? Reply with just the word." > "$TMP/r.txt"; grep -q PLUM "$TMP/r.txt" || fail "이어 띄운 뒤 대화를 기억한다: $(cat "$TMP/r.txt")"
  sleep 6; ask "$S" "$WRITE" > "$TMP/w.txt"; [ -e "$SANDBOX/probe.txt" ] || fail "auto면 안전한 명령은 묻지 않고 한다: $(cat "$TMP/w.txt")"
  pass "세션에서 auto로 바꾸면 같은 대화를 이어 띄운다"
}
scene_tools() {
  local T; T="$(new --permission-mode manual)"
  ask "$T" "Call the session_list tool of the porchr MCP server once, then reply with just DONE." > "$TMP/t.txt" 2>&1 & P=$!
  for _ in $(seq 1 600); do kill -0 "$P" 2>/dev/null || break; "$BIN" ls | grep "$T" | grep -c awaiting_permission > /dev/null && { "$BIN" deny "$T" > /dev/null; fail "session_list를 물었다"; }; sleep 0.1; done
  wait "$P"; see "$T" 'c=[x.get("title","") for x in k("tool_call","tool_call_update")]; print("    도구:", sorted(set(c))); assert any("session_list" in x for x in c), c'
  pass "정한 porchr 도구는 묻지 않는다"
}
for s in ${@:-status ask reopen auto tools}; do echo "== $s"; "scene_$s"; sleep 6; done
PASSED=1
echo "모두 통과 ($("$PORCHR_GROK_BIN" --version))"
