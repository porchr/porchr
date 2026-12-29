#!/bin/bash
# `porchr update`를 빈 HOME과 가짜 릴리스로 돌려 본다 (바깥에 요청하지 않는다: curl을 가로채 GitHub 주소를 임시 폴더로 돌린다).
# 확인: --check는 아무것도 바꾸지 않음, 설치 스크립트로 깐 것(깐 자리 그대로, 판 주소를 고정해 받기), 이미 최신, Homebrew(brew update 뒤 upgrade, formula가
#       아직 옛 판), 소스에서 빌드한 것·링크·직접 빌드한 것은 올리는 방법만(바깥에 묻지 않음), 도는 코어(도는 턴이 있거나 터미널이 아니면 그대로,
#       터미널이면 묻고 y일 때만 끈다), 받지 못함, 글 언어
# 사용자의 HOME·코어·깐 porchr에는 닿지 않는다 (HOME, 소켓, 상태 폴더를 임시 폴더로).
# 실행: bash tests/update_test.sh   (먼저 cargo build. 1분 안쪽)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SRC_BIN="$ROOT/target/debug/porchr"
[ -x "$SRC_BIN" ] || { echo "바이너리가 없다: $SRC_BIN (cargo build)"; exit 1; }
. "$ROOT/tests/test_tmp.sh"
TMP="$(test_tmp_new porchr-update "$SRC_BIN")"
TMP="$(cd "$TMP" && pwd -P)"
echo "임시 폴더: $TMP"
for v in $(env | sed -n 's/^\(PORCHR_[A-Z_]*\)=.*/\1/p; s/^\(XDG_[A-Z_]*\)=.*/\1/p'); do unset "$v"; done
REAL_CURL="$(command -v curl)"
H="$TMP/home"; BIN="$H/.local/bin"; DATA="$H/.local/share/porchr"
mkdir -p "$H" "$TMP/sandbox" "$TMP/fakebin"
export HOME="$H" PORCHR_SOCKET="$TMP/core.sock" PATH="$TMP/fakebin:/usr/bin:/bin:/usr/sbin:/sbin"
export PORCHR_CLAUDE_BIN="$ROOT/tests/fake_claude.py" PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl" PORCHR_FAKE_DELAY=0.002
export PORCHR_GROK_BIN=/no-such-dir/grok PORCHR_ANTIGRAVITY_BIN=/no-such-dir/agy
pass() { echo "  ok  $*"; }
fail() { echo "FAIL: $*"; [ -f "$TMP/out" ] && { echo "--- 마지막 출력"; cat "$TMP/out"; }; exit 1; }
cleanup() { "$SRC_BIN" stop >/dev/null 2>&1 || true; test_tmp_done "$TMP" "${UPDATE_PASSED:-}"; }
trap cleanup EXIT
out_has() { grep -qF -- "$1" "$TMP/out"; }
core_up() { "$SRC_BIN" status --json | grep -q '"running":true'; }

V="$("$SRC_BIN" --version | sed 's/^porchr //')"; NEW=9.0.0
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) T=aarch64-apple-darwin ;;
  Darwin-x86_64) T=x86_64-apple-darwin; [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ] && T=aarch64-apple-darwin ;;
  *) echo "설치 스크립트의 바이너리는 macOS만이다: 건너뛴다"; UPDATE_PASSED=1; exit 0 ;;
esac

# 가짜 릴리스 둘: 지금 판(진짜 바이너리)과 새 판(판 번호만 다르게 말하는 껍데기)
release() { # 폴더 판
  local d="$1" v="$2" w="$TMP/pack-$2"
  mkdir -p "$d" "$w/porchr-$v-$T/bin" "$w/porchr-ui-$v-$T/bin" "$w/porchr-nvim-$v" "$w/porchr-code-$v"
  if [ "$v" = "$V" ]; then cp "$SRC_BIN" "$w/porchr-$v-$T/bin/porchr"
  else printf '#!/bin/sh\n[ "$1" = --version ] && { echo "porchr %s"; exit 0; }\nexec "%s" "$@"\n' "$v" "$SRC_BIN" > "$w/porchr-$v-$T/bin/porchr"; fi
  printf '#!/bin/sh\necho "porchr-ui %s"\n' "$v" > "$w/porchr-ui-$v-$T/bin/porchr-ui"
  chmod +x "$w/porchr-$v-$T/bin/porchr" "$w/porchr-ui-$v-$T/bin/porchr-ui"
  echo "version = \"$v\"" > "$w/porchr-nvim-$v/porchr-plugin.toml"; echo "version = \"$v\"" > "$w/porchr-code-$v/porchr-bundle.toml"
  local p; for p in "porchr-$v-$T" "porchr-ui-$v-$T" "porchr-nvim-$v" "porchr-code-$v"; do (cd "$w" && COPYFILE_DISABLE=1 tar -cf - "$p" | gzip -1 > "$d/$p.tar.gz"); done
  printf 'porchr = "%s"\nporchr_ui = "%s"\nporchr_nvim = "%s"\nporchr_code = "%s"\ntargets = ["%s"]\n' "$v" "$v" "$v" "$v" "$T" > "$d/release.toml"
  cp "$ROOT/install/install.sh" "$d/"
  (cd "$d" && shasum -a 256 *.tar.gz release.toml install.sh > SHA256SUMS)
}
release "$TMP/old" "$V"; release "$TMP/new" "$NEW"

# GitHub 주소를 임시 폴더로 돌리는 curl: 받은 주소를 적는다. LATEST_DIR이 최신 릴리스다
cat > "$TMP/fakebin/curl" <<SH
#!/bin/bash
# macOS 27.3의 curl(8.14.1)처럼: --retry를 0이 아닌 값으로 주면 받지 못해도 0으로 끝난다
p=; for a in "\$@"; do [ "\$p" != --retry ] || [ "\$a" = 0 ] || exit 0; p="\$a"; done
# BUSY=<수>: 처음 <수>번은 503. SLOW=<수>: 처음 <수>번은 글자 가운데서 시간 초과. CUT=1: install.sh를 반만 주고 끊긴다
if [ -n "\${SLOW:-}" ] && [ "\$(cat "$TMP/busy" 2>/dev/null || echo 0)" -lt "\$SLOW" ]; then
  echo \$((\$(cat "$TMP/busy" 2>/dev/null || echo 0) + 1)) > "$TMP/busy"; printf '\352\260\200\353\n200'; exit 28
fi
if [ -n "\${BUSY:-}" ] && [ "\$(cat "$TMP/busy" 2>/dev/null || echo 0)" -lt "\$BUSY" ]; then
  echo \$((\$(cat "$TMP/busy" 2>/dev/null || echo 0) + 1)) > "$TMP/busy"; printf '\n503'; exit 22
fi
case "\${CUT:-}:\$*" in 1:*/install.sh*) head -c 3000 "$TMP/new/install.sh"; printf '\n200'; exit 18 ;; esac
args=()
for a in "\$@"; do
  case "\$a" in
    https://github.com/porchr/porchr/releases/latest/download/*) echo "\$a" >> "$TMP/urls"; a="file://\${LATEST_DIR:-$TMP/new}/\${a##*/}" ;;
    https://github.com/porchr/porchr/releases/download/v$NEW/*) echo "\$a" >> "$TMP/urls"; a="file://$TMP/new/\${a##*/}" ;;
    https://*) echo "모르는 주소: \$a" >&2; exit 22 ;;
  esac
  args+=("\$a")
done
exec "$REAL_CURL" "\${args[@]}"
SH
chmod +x "$TMP/fakebin/curl"
install_old() { PORCHR_RELEASE_URL="file://$TMP/old" sh "$TMP/old/install.sh" > "$TMP/out" 2>&1 || fail "지금 판 깔기"; : > "$TMP/urls"; }
tree_sum() { (cd "$H/.local" && find . -type f -not -path './state/*' -print0 | sort -z | xargs -0 shasum) | shasum; }
# 터미널에서 돌린다: 물으면 답을 친다. pty_run <답> <명령 …> (출력은 $TMP/out, 종료 코드 그대로)
pty_run() {
  python3 -I - "$TMP/out" "$@" <<'PY'
import os, pty, sys, time, select
out, answer, cmd = sys.argv[1], sys.argv[2], sys.argv[3:]
pid, fd = pty.fork()
if pid == 0:
    os.execv(cmd[0], cmd)
buf, sent, end = b"", False, time.time() + 60
while time.time() < end:
    if select.select([fd], [], [], 0.2)[0]:
        try:
            d = os.read(fd, 65536)
        except OSError:
            break
        if not d:
            break
        buf += d
    if not sent and b"[y/N]" in buf:
        os.write(fd, answer.encode() + b"\n"); sent = True
open(out, "wb").write(buf.replace(b"\r", b""))
sys.exit(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]))
PY
}

# --- 직접 빌드한 것: 올리는 방법만, 바깥에 묻지 않는다 ---
: > "$TMP/urls"
"$SRC_BIN" update > "$TMP/out" 2>&1 && fail "직접 빌드한 것은 올리지 않는다 (종료 코드 1)"
out_has "installed: porchr $V (a source build or a symlink)" && out_has "$SRC_BIN was not installed by the install script or Homebrew" || fail "까닭과 할 일"
[ ! -s "$TMP/urls" ] || fail "올리지 않을 것이면 바깥에 묻지 않는다: $(cat "$TMP/urls")"
"$SRC_BIN" update --check > "$TMP/out" 2>&1 || fail "직접 빌드한 것도 --check는 된다"
out_has "latest release: porchr $NEW" || fail "--check는 최신 판을 보인다"
pass "직접 빌드한 것: 올리는 방법만 보이고 바깥에 묻지 않는다, --check는 최신 판을"

# --- --check: 깐 판과 최신 판만 ---
install_old
B1="$(tree_sum)"
"$BIN/porchr" update --check > "$TMP/out" 2>&1 || fail "--check"
out_has "installed: porchr $V (install script)" && out_has "latest release: porchr $NEW" && out_has "to upgrade: porchr update" || fail "깐 판·깐 방법·최신 판"
[ "$(cat "$TMP/urls")" = "https://github.com/porchr/porchr/releases/latest/download/release.toml" ] || fail "--check가 받는 것은 릴리스 목록 하나: $(cat "$TMP/urls")"
[ "$(tree_sum)" = "$B1" ] || fail "--check는 아무것도 바꾸지 않는다"
LATEST_DIR="$TMP/old" "$BIN/porchr" update > "$TMP/out" 2>&1 || fail "이미 최신이면 종료 코드 0"
out_has "already the latest release" || fail "이미 최신"
[ "$(tree_sum)" = "$B1" ] || fail "이미 최신이면 다시 깔지 않는다"
sed "s/^porchr = .*/porchr = \"0.0.1\"/" "$TMP/old/release.toml" > "$TMP/older.toml"; mkdir -p "$TMP/older"; mv "$TMP/older.toml" "$TMP/older/release.toml"
LATEST_DIR="$TMP/older" "$BIN/porchr" update > "$TMP/out" 2>&1 && out_has "newer than the latest release" || fail "최신 릴리스보다 새 판이면 내리지 않는다"
[ "$(tree_sum)" = "$B1" ] || fail "내리지 않는다"
LATEST_DIR="$TMP/없는곳" "$BIN/porchr" update --check > "$TMP/out" 2>&1 && fail "받지 못하면 실패"
out_has "could not download https://github.com/porchr/porchr/releases/latest/download/release.toml" || fail "받지 못한 주소"
"$BIN/porchr" status > /dev/null; "$BIN/porchr" ls > /dev/null 2>&1 || true
"$BIN/porchr" stop > /dev/null 2>&1 || true
[ "$(grep -c . "$TMP/urls")" = 4 ] || fail "다른 명령은 새 판을 확인하지 않는다: $(cat "$TMP/urls")"
pass "--check는 릴리스 목록 하나만 받고 아무것도 바꾸지 않는다, 이미 최신·더 새 판·받지 못함, 다른 명령은 확인하지 않는다"

# --- 설치 스크립트를 받지 못하거나 도중에 끊기면: 성공이라고 하지 않고 아무것도 바꾸지 않는다. 잠깐의 실패는 다시 받는다 ---
mv "$TMP/new/install.sh" "$TMP/install-kept.sh"; echo "retry = 1" > "$H/.curlrc" # 사용자의 curl 설정이 --retry를 켜 두었어도
"$BIN/porchr" update < /dev/null > "$TMP/out" 2>&1 && fail "설치 스크립트를 받지 못했는데 성공이라고 한다"
out_has "could not download https://github.com/porchr/porchr/releases/download/v$NEW/install.sh" || fail "받지 못한 설치 스크립트"
mv "$TMP/install-kept.sh" "$TMP/new/install.sh"; rm "$H/.curlrc"
CUT=1 "$BIN/porchr" update < /dev/null > "$TMP/out" 2>&1 && fail "설치 스크립트가 끊겼는데 성공이라고 한다"
out_has "could not download https://github.com/porchr/porchr/releases/download/v$NEW/install.sh" || fail "끊긴 설치 스크립트"
[ "$(tree_sum)" = "$B1" ] || fail "받지 못하면 아무것도 바꾸지 않는다"
rm -f "$TMP/busy"; BUSY=2 "$BIN/porchr" update --check > "$TMP/out" 2>&1 && out_has "latest release: porchr $NEW" || fail "잠깐 503이면 다시 받는다"
[ "$(cat "$TMP/busy")" = 2 ] || fail "503이 두 번 났어야 한다"
rm -f "$TMP/busy"; SLOW=1 "$BIN/porchr" update --check > "$TMP/out" 2>&1 && out_has "latest release: porchr $NEW" || fail "글자 가운데서 시간이 넘었어도 다시 받는다"
pass "설치 스크립트를 받지 못했거나 끊겼으면 실패로 끝나고 그대로, 잠깐의 503과 시간 초과는 다시 받는다, ~/.curlrc의 retry"

# --- 설치 스크립트로 깐 것: 도는 턴이 있으면 (터미널이어도) 묻지 않고 코어를 그대로 ---
install_old
SID="$("$BIN/porchr" new --cwd "$TMP/sandbox")"
"$BIN/porchr" stop > /dev/null
export PORCHR_FAKE_DELAY=0.4
"$BIN/porchr" prompt "$SID" "올리는 동안 도는 턴" --wait > "$TMP/turn.out" 2>&1 &
TURN=$!
for _ in $(seq 1 100); do "$SRC_BIN" status --json | grep -q '"inTurn":1' && break; sleep 0.1; done
"$SRC_BIN" status --json | grep -q '"inTurn":1' || fail "턴이 돌고 있어야 한다"
pty_run y "$BIN/porchr" update || fail "설치 스크립트로 올리기"
out_has "Installed: porchr $NEW" && out_has "turns running: 1" || fail "새 판을 깔고 도는 코어를 알린다"
out_has "[y/N]" && fail "도는 턴이 있으면 묻지 않는다"
wait "$TURN" || fail "도는 턴은 끝까지 간다: $(cat "$TMP/turn.out")"
core_up || fail "코어는 그대로 돈다"
[ "$("$BIN/porchr" --version)" = "porchr $NEW" ] || fail "깐 자리에 새 판"
grep -q "^porchr = \"$NEW\"" "$DATA/install.toml" || fail "깐 것 목록"
grep -v -e "/latest/download/release.toml$" "$TMP/urls" | grep -qv "/download/v$NEW/" && fail "판을 안 뒤에는 그 판 주소로만 받는다: $(cat "$TMP/urls")"
export PORCHR_FAKE_DELAY=0.002
pass "설치 스크립트로 깐 것: 그 판의 설치 스크립트로 깐 자리에, 도는 턴이 있으면 터미널이어도 묻지 않고 코어와 턴은 그대로"

# --- 지난번 설치가 도중에 멈췄다: porchr만 새 판이고 깐 것 목록은 옛 판 ---
install_old; sed -i '' 's/^porchr = .*/porchr = "0.0.9"/' "$DATA/install.toml"
LATEST_DIR="$TMP/old" "$BIN/porchr" update --check > "$TMP/out" 2>&1 && out_has "the last install stopped before it finished" && out_has "to upgrade: porchr update" || fail "--check도 알린다"
PORCHR_RELEASE_URL="file://$TMP/old" "$BIN/porchr" update < /dev/null > "$TMP/out" 2>&1 || fail "다시 깔기"
out_has "Installed: porchr $V" && grep -q "^porchr = \"$V\"" "$DATA/install.toml" || fail "이미 최신이라고 하지 않고 다시 깐다"
pass "지난번 설치가 도중에 멈췄으면 같은 판이어도 다시 깐다"

# --- 하던 일이 없을 때: 터미널이 아니면 그대로, 터미널이면 묻는다 ---
install_old
"$BIN/porchr" update < /dev/null > "$TMP/out" 2>&1 || fail "터미널이 아닐 때"
out_has "is left alone" || fail "코어를 그대로 둔다고 알린다"
[ "$(grep -c "left alone" "$TMP/out")" = 1 ] || fail "설치 스크립트가 한 말을 되풀이하지 않는다"
out_has "[y/N]" && fail "터미널이 아니면 묻지 않는다"
core_up || fail "터미널이 아니면 코어를 끄지 않는다"
install_old
pty_run "" "$BIN/porchr" update || fail "그냥 Enter"
out_has "the old core (version $V) is still running" && out_has "[y/N]" && out_has "left the core running" || fail "묻고, 기본은 아니오"
core_up || fail "y가 아니면 끄지 않는다"
install_old
pty_run y "$BIN/porchr" update || fail "y"
out_has "stopped the core" || fail "y면 끈다"
core_up && fail "y면 코어가 꺼진다"
pass "하던 일이 없는 옛 코어: 터미널이 아니면 그대로, 터미널이면 묻고 y일 때만 끈다"

# --- 다른 자리에 깐 것도 그 자리에 ---
rm -rf "$H/.local"
PORCHR_BIN_DIR="$H/my tools" PORCHR_DATA_DIR="$H/my data" PORCHR_RELEASE_URL="file://$TMP/old" sh "$TMP/old/install.sh" > "$TMP/out" 2>&1 || fail "다른 자리에 깔기"
PORCHR_DATA_DIR="$H/my data" "$H/my tools/porchr" update < /dev/null > "$TMP/out" 2>&1 || fail "다른 자리에 깐 것 올리기"
[ "$("$H/my tools/porchr" --version)" = "porchr $NEW" ] && [ ! -e "$BIN/porchr" ] || fail "깐 자리 그대로 올린다"
pass "다른 자리(PORCHR_BIN_DIR)에 깐 것은 그 자리에"

# --- 소스에서 빌드해 깐 것·링크: 방법만 ---
install_old
sed -i '' "s#^from = .*#from = \"source:$TMP/src\"#" "$DATA/install.toml"; mkdir -p "$TMP/src/porchr/install"; cp "$ROOT/install/install.sh" "$TMP/src/porchr/install/"
B1="$(tree_sum)"
"$BIN/porchr" update > "$TMP/out" 2>&1 && fail "소스에서 깐 것은 올리지 않는다"
out_has "sh $TMP/src/porchr/install/install.sh --from-source --source-dir $TMP/src" || fail "그 폴더로 다시 까는 명령"
rm -rf "$TMP/src"
"$BIN/porchr" update > "$TMP/out" 2>&1 && fail "소스에서 깐 것은 올리지 않는다"
out_has "| sh -s -- --from-source" || fail "받아서 빌드한 폴더가 없으면 릴리스를 다시 빌드하는 명령"
[ "$(tree_sum)" = "$B1" ] && [ ! -s "$TMP/urls" ] || fail "아무것도 바꾸지도 받지도 않는다"
install_old; mv "$BIN/porchr" "$TMP/linked-porchr"; ln -s "$TMP/linked-porchr" "$BIN/porchr"
"$BIN/porchr" update > "$TMP/out" 2>&1 && fail "링크는 올리지 않는다"
out_has "$TMP/linked-porchr was not installed by" && [ -L "$BIN/porchr" ] || fail "링크는 그대로 두고 가리키는 것을 알린다"
rm "$BIN/porchr"
pass "소스에서 깐 것·링크: 건드리지 않고 올리는 방법만"

# --- Homebrew ---
P="$TMP/brew"; mkdir -p "$P/bin" "$P/Cellar/porchr/$V/bin"; cp "$SRC_BIN" "$P/Cellar/porchr/$V/bin/porchr"; ln -s "../Cellar/porchr/$V/bin/porchr" "$P/bin/porchr"
cat > "$P/bin/brew" <<SH
#!/bin/sh
echo "\$*" >> "$TMP/brew.log"
[ "\$1" = update ] && [ -e "$TMP/tap-broken" ] && exit 1
[ "\$1" = upgrade ] && [ ! -e "$TMP/tap-behind" ] || exit 0
mkdir -p "$P/Cellar/porchr/$NEW/bin"; cp "$TMP/pack-$NEW/porchr-$NEW-$T/bin/porchr" "$P/Cellar/porchr/$NEW/bin/porchr"
ln -sf "../Cellar/porchr/$NEW/bin/porchr" "$P/bin/porchr"
SH
chmod +x "$P/bin/brew"; : > "$TMP/urls"
"$P/bin/porchr" update --check > "$TMP/out" 2>&1 && out_has "installed: porchr $V (Homebrew)" || fail "Homebrew로 깐 것 --check"
[ ! -e "$TMP/brew.log" ] || fail "--check는 brew를 부르지 않는다"
touch "$TMP/tap-behind"
"$P/bin/porchr" update > "$TMP/out" 2>&1 && fail "formula가 아직 옛 판이면 실패"
out_has "Homebrew still has porchr $V" || fail "formula가 아직 옛 판이라고 알린다"
rm "$TMP/tap-behind" "$TMP/brew.log"
# brew update는 상관없는 tap 하나 때문에도 실패한다: 그래도 올린다
touch "$TMP/tap-broken"
"$SRC_BIN" ls > /dev/null 2>&1   # 옛 코어
"$P/bin/porchr" update < /dev/null > "$TMP/out" 2>&1 || fail "Homebrew로 올리기"
[ "$(cat "$TMP/brew.log")" = "update
upgrade porchr" ] || fail "brew update 뒤 brew upgrade porchr: $(cat "$TMP/brew.log")"
out_has "brew update failed" && out_has "upgraded to porchr $NEW" && out_has "the running core (version $V, turns running: 0" || fail "올린 판과 도는 코어"
core_up || fail "터미널이 아니면 코어를 끄지 않는다"
"$SRC_BIN" stop > /dev/null
grep -q "install.sh" "$TMP/urls" && fail "Homebrew로 깐 것에 설치 스크립트를 돌리지 않는다"
pass "Homebrew: brew update 뒤 brew upgrade porchr, --check는 brew를 부르지 않음, brew update가 실패해도 올려 봄, formula가 아직 옛 판이면 알림"

# --- 한국어 ---
printf 'lang = "ko"\n' > "$TMP/ko.toml"
PORCHR_CONFIG="$TMP/ko.toml" "$SRC_BIN" update --check > "$TMP/out" 2>&1 && out_has "깐 판: porchr $V (직접 빌드했거나 링크로 둔 것)" && out_has "최신 릴리스: porchr $NEW" || fail "lang = ko"
pass "lang = ko면 한국어"
[ ! -e "$H/.config" ] || fail "~/.config에 쓰지 않는다"
UPDATE_PASSED=1
echo PASS
