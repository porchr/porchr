# 시험 스크립트의 임시 폴더 다루기. source해서 쓴다 (e2e_fake.sh, install_test.sh, ../porchr-ui/tests/ui_tmux.sh).
#
# 규칙: 임시 폴더는 내장 디스크의 $TMPDIR에 두고, 시험이 다 지나면 지우고 실패하면 남긴다 (실패한 회차를 들여다보게).
# 돌 때마다 남기면 폴더(복사한 실행 파일·상태 폴더)가 쌓여 디스크를 채운다.
#
#   test_tmp_new <접두사>          새 임시 폴더를 만들어 경로를 낸다. 앞 회차가 남긴 시험 코어를 먼저 끈다 (아래)
#   test_tmp_done <폴더> <다 지났나>  끝낼 때 (trap): 다 지났으면(1) 폴더를 지운다
#
# 앞 회차의 시험 코어: 시험 스크립트는 끝날 때(trap EXIT) 제 코어를 끄지만, SIGKILL로 끊기면 trap이 돌지 않아 데몬인 코어가 부모 없이
# 남는다 (가짜 claude 자식들과 함께). 그래서 새 회차를 시작할 때 같은 접두사의 폴더 가운데 그 회차를 돌린 셸이 이미 없는 것의 소켓마다
# `porchr stop`을 보낸다. 같이 도는 다른 회차(셸이 살아 있다)는 건드리지 않는다. 폴더는 지우지 않는다 (실패한 회차의 것일 수 있다).
# 돌린 셸을 적지 않은 옛 폴더는 모르니 건드리지 않는다.

# test_tmp_sweep <접두사> <porchr 바이너리>: 앞 회차가 남긴 시험 코어를 끈다
test_tmp_sweep() {
  local prefix="$1" bin="$2" d pid sock
  [ -x "$bin" ] || return 0
  for d in "${TMPDIR:-/tmp}"/"$prefix".*; do
    [ -d "$d" ] && [ -f "$d/runner.pid" ] || continue
    pid="$(cat "$d/runner.pid" 2>/dev/null || true)"
    [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null && continue
    for sock in "$d"/*.sock; do
      [ -S "$sock" ] || continue
      PORCHR_SOCKET="$sock" "$bin" stop >/dev/null 2>&1 || true
    done
  done
}

# test_tmp_new <접두사> [porchr 바이너리]: 새 임시 폴더 (돌린 셸을 적는다). 바이너리를 주면 앞 회차가 남긴 시험 코어를 먼저 끈다
test_tmp_new() {
  local prefix="$1" bin="${2:-}" d
  [ -n "$bin" ] && test_tmp_sweep "$prefix" "$bin"
  d="$(mktemp -d "${TMPDIR:-/tmp}/$prefix.XXXXXX")"
  echo "$$" > "$d/runner.pid"
  echo "$d"
}

# test_tmp_done <폴더> <다 지났나 (1이면 지운다)>
test_tmp_done() {
  local d="$1" passed="${2:-}"
  if [ "$passed" = 1 ] && [ -n "$d" ] && [ -d "$d" ]; then
    rm -rf "$d"
  fi
}
