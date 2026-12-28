#!/bin/bash
# 설치 스크립트를 빈 HOME에서 돌려 본다. 내려받기는 file:// 주소의 릴리스 자산으로 한다 (공개 주소는 0.1.0 날에 다시).
# 확인: 처음 깔기(curl … | sh), 깔린 곳·버전·깐 것 목록, 셸 설정·~/.config·기록을 건드리지 않음, PATH·에이전트 CLI 안내,
#       업그레이드 때 도는 코어와 도는 턴을 건드리지 않음, 링크는 건드리지 않음, 체크섬, Linux·버전 안내,
#       도는 코어가 있으면 지우지 않음, 지우기는 깐 것만, --from-source --source-dir, Homebrew formula 하나(porchr.rb), 글 언어(설정 lang),
#       화면 묶음 porchr-code도 같이 깔고 지움(플러그인 API 판이 porchr-ui와 맞아야 묶는다)
# 사용자의 HOME·코어·tmux에는 닿지 않는다 (HOME, 소켓, 상태 폴더를 임시 폴더로).
# 실행: bash tests/install_test.sh   (먼저 이 저장소와 ../porchr-ui에서 cargo build --release)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BUNDLE="$(cd "$ROOT/.." && pwd)"
# 임시 폴더: 다 지나면 지우고 실패하면 남긴다. 앞 회차가 SIGKILL로 끊겨 남긴 시험 코어는 먼저 끈다 (tests/test_tmp.sh)
. "$ROOT/tests/test_tmp.sh"
TMP="$(test_tmp_new porchr-install-test "$ROOT/target/release/porchr")"
REAL_CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
TMUX_BIN="$(command -v tmux || true)"
CARGO_DIR="$(dirname "$(command -v cargo)")"
echo "임시 폴더: $TMP"

DIST="$TMP/dist"
# 묶을 화면 묶음 (아래에서 PORCHR_* 환경 변수를 지우기 전에 정해 두고, 묶기와 맞대기가 같은 폴더를 보게)
CODE_SRC="${PORCHR_CODE_DIR:-$BUNDLE/porchr-code}"
UI_SRC="${PORCHR_UI_DIR:-$BUNDLE/porchr-ui}"
PORCHR_CODE_DIR="$CODE_SRC" PORCHR_UI_DIR="$UI_SRC" bash "$ROOT/install/package.sh" --out "$DIST" --prebuilt > "$TMP/package.log"
PV="$(sed -n 's/^porchr = "\(.*\)"/\1/p' "$DIST/release.toml")"
UV="$(sed -n 's/^porchr_ui = "\(.*\)"/\1/p' "$DIST/release.toml")"
CV="$(sed -n 's/^porchr_code = "\(.*\)"/\1/p' "$DIST/release.toml")"

# 시험마다 새 HOME. 사용자의 porchr 환경 변수는 지운다 (기본 자리를 본다)
H="$TMP/home"
mkdir -p "$H" "$TMP/sandbox" "$TMP/fakebin"
for v in $(env | sed -n 's/^\(PORCHR_[A-Z_]*\)=.*/\1/p; s/^\(XDG_[A-Z_]*\)=.*/\1/p'); do unset "$v"; done
export HOME="$H" PORCHR_SOCKET="$TMP/core.sock"
export PORCHR_CLAUDE_BIN="$ROOT/tests/fake_claude.py" PORCHR_FAKE_FIXTURE="$ROOT/fixtures/claude/multiturn.jsonl"
# 코어가 뜰 때의 확인이 사용자의 grok·agy를 띄우지 않게 (e2e_grok.sh·e2e_antigravity.sh가 본다)
export PORCHR_GROK_BIN=/no-such-dir/grok PORCHR_ANTIGRAVITY_BIN=/no-such-dir/agy PORCHR_CODEX_BIN=/no-such-dir/codex
BASE_PATH="/usr/bin:/bin:/usr/sbin:/sbin"
export PATH="$BASE_PATH"
BIN="$H/.local/bin"
PLUG="$H/.local/share/porchr/plugins/porchr-nvim"
CODE="$H/.local/share/porchr/plugins/porchr-code"
RECEIPT="$H/.local/share/porchr/install.toml"

pass() { echo "  ok  $*"; }
fail() { echo "FAIL: $*"; [ -f "$TMP/out" ] && { echo "--- 마지막 출력"; cat "$TMP/out"; }; exit 1; }
cleanup() { [ -z "$TMUX_BIN" ] || "$TMUX_BIN" -L "porchr-install-$$" kill-server >/dev/null 2>&1 || true; "$BIN/porchr" stop >/dev/null 2>&1 || true; test_tmp_done "$TMP" "${INSTALL_PASSED:-}"; }
trap cleanup EXIT
run() { # 설치 스크립트를 돌린다. 출력은 $TMP/out
  PORCHR_RELEASE_URL="file://$DIST" sh "$DIST/install.sh" "$@" > "$TMP/out" 2>&1
}
out_has() { grep -qF -- "$1" "$TMP/out"; }

# 묶음에 라이선스 파일: 둘 다 LICENSE와 THIRD-PARTY-LICENSES.md(의존 crate 라이선스 모음), porchr-ui는 THIRD-PARTY-NOTICES.md도 (Neovim·Vim에서 옮긴 코드)
for a in "$DIST"/porchr-ui-*.tar.gz; do
  tar -tzf "$a" | grep -q '/THIRD-PARTY-NOTICES.md$' || fail "porchr-ui 묶음에 THIRD-PARTY-NOTICES.md가 없다: $a"
  tar -tzf "$a" | grep -q '/THIRD-PARTY-LICENSES.md$' || fail "porchr-ui 묶음에 THIRD-PARTY-LICENSES.md가 없다: $a"
  tar -tzf "$a" | grep -q '/LICENSE$' || fail "porchr-ui 묶음에 LICENSE가 없다: $a"
done
for a in "$DIST"/porchr-[0-9]*.tar.gz; do
  tar -tzf "$a" | grep -q '/LICENSE$' || fail "porchr 묶음에 LICENSE가 없다: $a"
  tar -tzf "$a" | grep -q '/THIRD-PARTY-LICENSES.md$' || fail "porchr 묶음에 THIRD-PARTY-LICENSES.md가 없다: $a"
done
pass "묶음의 라이선스 파일 (둘 다 LICENSE·THIRD-PARTY-LICENSES.md, porchr-ui THIRD-PARTY-NOTICES.md)"

# --- 화면 묶음 porchr-code: 릴리스 자산 하나, 판은 porchr-bundle.toml, 플러그인 API는 porchr-ui와 같다
[ -n "$CV" ] && [ "$CV" = "$(sed -n 's/^version *= *"\(.*\)".*/\1/p' "$CODE_SRC/porchr-bundle.toml" | head -1)" ] || fail "release.toml의 porchr_code는 porchr-bundle.toml의 판: $(cat "$DIST/release.toml")"
UAPI="$(sed -n 's/^pub const PLUGIN_API: u32 = \([0-9][0-9]*\);.*/\1/p' "$UI_SRC/src/discover.rs")"
grep -qx "plugin_api = $UAPI" "$DIST/release.toml" || fail "release.toml의 plugin_api는 porchr-ui PLUGIN_API($UAPI)"
A="$DIST/porchr-code-$CV.tar.gz"
[ -f "$A" ] || fail "porchr-code 묶음: $(ls "$DIST")"
tar -tzf "$A" | grep -qx "porchr-code-$CV/porchr-bundle.toml" || fail "porchr-code 묶음 맨 위에 porchr-bundle.toml"
tar -tzf "$A" | grep -qx "porchr-code-$CV/keymap/porchr-plugin.toml" || fail "porchr-code 묶음에 조작 플러그인 keymap/"
tar -tzf "$A" | grep -qx "porchr-code-$CV/LICENSE" || fail "porchr-code 묶음에 LICENSE"
tar -tzf "$A" | grep -q '/\.git/' && fail "porchr-code 묶음에 .git을 넣지 않는다"
grep -q "porchr-code-$CV.tar.gz" "$DIST/SHA256SUMS" || fail "SHA256SUMS에 porchr-code 묶음"
# 판이 다른 화면 묶음은 묶지 않는다 (묶음 매니페스트도, 묶음 안 플러그인 매니페스트도)
# 저장소가 링크여도 속을 베낀다 (`/.`): 링크째 베끼면 아래의 rm과 sed가 진짜 저장소에 닿는다
mkdir "$TMP/code-api"; cp -R "$CODE_SRC/." "$TMP/code-api/"
[ ! -L "$TMP/code-api" ] || fail "사본이 링크다: $TMP/code-api"
rm -rf "$TMP/code-api/.git"
sed -i '' 's/^api = .*/api = 99/' "$TMP/code-api/porchr-bundle.toml"
PORCHR_UI_DIR="$UI_SRC" PORCHR_CODE_DIR="$TMP/code-api" bash "$ROOT/install/package.sh" --out "$TMP/dist-api" --prebuilt > "$TMP/out" 2>&1 && fail "묶음 api가 porchr-ui와 다르면 멈춘다"
out_has "porchr-code" || fail "묶음 api 까닭: $(cat "$TMP/out")"
sed -i '' "s/^api = .*/api = $UAPI/" "$TMP/code-api/porchr-bundle.toml"; sed -i '' 's/^api = .*/api = 99/' "$TMP/code-api/tree/porchr-plugin.toml"
PORCHR_UI_DIR="$UI_SRC" PORCHR_CODE_DIR="$TMP/code-api" bash "$ROOT/install/package.sh" --out "$TMP/dist-api2" --prebuilt > "$TMP/out" 2>&1 && fail "묶음 안 플러그인 api가 다르면 멈춘다"
out_has "tree" || fail "묶음 안 플러그인 api 까닭: $(cat "$TMP/out")"
sed -i '' 's/^api = .*/api = '"$UAPI"'/' "$TMP/code-api/tree/porchr-plugin.toml"; sed -i '' 's/^version = .*/version = "9.9.9"/' "$TMP/code-api/statusline/porchr-plugin.toml"
PORCHR_UI_DIR="$UI_SRC" PORCHR_CODE_DIR="$TMP/code-api" bash "$ROOT/install/package.sh" --out "$TMP/dist-api3" --prebuilt > "$TMP/out" 2>&1 && fail "묶음 안 플러그인 판이 묶음 판과 다르면 멈춘다"
out_has "statusline" || fail "묶음 안 플러그인 판 까닭: $(cat "$TMP/out")"
rm -rf "$TMP/code-api" "$TMP/dist-api" "$TMP/dist-api2" "$TMP/dist-api3"
# 릴리스 목록 한 줄: porchr_code도 소스와 맞춰 보고, release workflow가 받을 태그로 알린다
printf '[[release]]\nporchr = "9.0.0"\nporchr_ui = "9.0.1"\nporchr_nvim = "9.0.2"\nporchr_code = "9.0.3"\nprotocol = 1\nplugin_api = 3\n' > "$TMP/releases.toml"
PORCHR_RELEASE_LIST="$TMP/releases.toml" bash "$ROOT/install/package.sh" --print-refs 9.0.0 > "$TMP/out" 2>&1 || fail "--print-refs"
out_has "ui=9.0.1" && out_has "nvim=9.0.2" && out_has "code=9.0.3" || fail "--print-refs는 porchr-code 판도: $(cat "$TMP/out")"
pass "화면 묶음 porchr-code: 묶음 하나(porchr-bundle.toml·keymap/·LICENSE, .git 없음), release.toml porchr_code·plugin_api, API 판·묶음 안 플러그인 판이 다르면 묶지 않음, --print-refs code"
# 한글 음절(UTF-8 첫 바이트 0xEA~0xED)이 없다: 영어로 도는 장면에서 m 없이 더한 한국어 글을 잡는다
out_no_hangul() { ! LC_ALL=C grep -q "$(printf '[\352-\355]')" "$TMP/out"; }
inode() { stat -f %i "$1"; }

# --- Homebrew formula: 하나가 셋을 같이 깐다. 같은 tap의 formula에 기대면 Homebrew 6 Tap Trust가 한 줄 설치를 막는다
[ -f "$DIST/porchr.rb" ] && [ ! -e "$DIST/porchr-ui.rb" ] || fail "formula는 porchr.rb 하나"
grep -q 'depends_on' "$DIST/porchr.rb" && fail "formula는 다른 formula에 기대지 않는다"
grep -q 'resource "porchr-ui"' "$DIST/porchr.rb" && grep -q 'resource "porchr-nvim"' "$DIST/porchr.rb" || fail "porchr-ui·porchr-nvim은 resource로"
grep -q 'bin.install "bin/porchr-ui"' "$DIST/porchr.rb" || fail "porchr-ui도 bin에"
grep -q 'resource "porchr-code"' "$DIST/porchr.rb" && grep -q 'share/"porchr/plugins/porchr-code"' "$DIST/porchr.rb" || fail "porchr-code도 resource로, 실행 파일 옆 share/porchr/plugins에"
grep -A1 "porchr-code-$CV.tar.gz" "$DIST/porchr.rb" | grep -q "sha256 \"$(shasum -a 256 "$DIST/porchr-code-$CV.tar.gz" | cut -d' ' -f1)\"" || fail "porchr-code 묶음의 체크섬"
grep -q 'porchr/plugins/porchr-code/porchr-bundle.toml' "$DIST/porchr.rb" || fail "brew test가 화면 묶음을 본다"
HOST_TARGET="$(sed -n 's/^targets = \["\(.*\)"\]/\1/p' "$DIST/release.toml")"
grep -qF "porchr-ui-$UV-$HOST_TARGET.tar.gz" "$DIST/porchr.rb" || fail "이 컴퓨터 target의 porchr-ui 묶음 주소"
grep -A1 "porchr-ui-$UV-$HOST_TARGET.tar.gz" "$DIST/porchr.rb" | grep -q "sha256 \"$(shasum -a 256 "$DIST/porchr-ui-$UV-$HOST_TARGET.tar.gz" | cut -d' ' -f1)\"" || fail "porchr-ui 묶음의 체크섬"
grep -q '@[A-Z_]*@' "$DIST/porchr.rb" && fail "틀의 자리가 남지 않는다"
pass "Homebrew formula 하나 (porchr.rb: porchr-ui·porchr-nvim·porchr-code resource, depends_on 없음, 이 target의 체크섬)"

# --- 처음 깔기: 파이프로 (curl … | sh)
cat "$DIST/install.sh" | sh -s -- --help > "$TMP/out" 2>&1 || fail "--help"
out_has "sh install.sh --uninstall" || fail "파이프로 돌아도 --help가 보여야 한다 (\$0이 파일이 아니다)"
curl -fsSL "file://$DIST/install.sh" | PORCHR_RELEASE_URL="file://$DIST" sh > "$TMP/out" 2>&1 || fail "처음 깔기"
[ "$("$BIN/porchr" --version)" = "porchr $PV" ] || fail "~/.local/bin/porchr"
[ "$("$BIN/porchr-ui" --version)" = "porchr-ui $UV" ] || fail "~/.local/bin/porchr-ui"
[ -f "$PLUG/porchr-plugin.toml" ] && [ -f "$PLUG/init.lua" ] || fail "기본 플러그인이 porchr-ui가 찾는 곳에 깔려야 한다"
[ -f "$CODE/porchr-bundle.toml" ] && [ -f "$CODE/tree/init.lua" ] && [ -f "$CODE/keymap/porchr-plugin.toml" ] || fail "화면 묶음 porchr-code가 porchr-ui가 찾는 곳에 깔려야 한다"
grep -qF "\"$CODE\"," "$RECEIPT" && grep -q "^porchr_code = \"$CV\"" "$RECEIPT" || fail "깐 것 목록에 porchr-code: $(cat "$RECEIPT")"
out_has "porchr-code $CV" || fail "깐 porchr-code 판을 알린다"
[ "$("$BIN/porchr" ui --version)" = "porchr-ui $UV" ] || fail "porchr ui는 옆에 깐 porchr-ui를 띄운다"
grep -q "^porchr = \"$PV\"" "$RECEIPT" && grep -qF "\"$BIN/porchr-ui\"," "$RECEIPT" && grep -qF "\"$PLUG\"," "$RECEIPT" || fail "깐 것 목록: $(cat "$RECEIPT")"
out_has "Installed: porchr $PV, porchr-ui $UV" || fail "깐 버전을 알린다"
out_has 'export PATH="$HOME/.local/bin:$PATH"' || fail "PATH에 없으면 더할 줄을 보여 준다"
# 시험한 에이전트 CLI의 판은 릴리스 목록에서 온다 (목록에 없는 개발 판을 묶으면 비어 있고, 안내는 Claude Code만)
# codex 칸이 없는 줄이면 비어 있다 (맨 위 줄 것만 본다)
listed_codex() { awk '/^\[\[release\]\]/{n++} n==1' "$ROOT/install/releases.toml" | sed -n 's/^codex = "\(.*\)"/\1/p'; }
listed() { sed -n "s/^$1 = \"\(.*\)\"/\1/p" "$ROOT/install/releases.toml" | head -1; }
[[ "$PV" == *-* ]] || {
out_has "claude (Claude Code) not found. porchr uses an installed agent CLI" && out_has "https://x.ai/cli" && out_has "https://antigravity.google/docs/cli/" || fail "에이전트 CLI가 없으면 셋을 알린다 (깔지 않는다)"
tested() { sed -n "s/^$1 = \"\(.*\)\"/\1/p" "$DIST/release.toml"; }
[ -n "$(tested grok)" ] && [ "$(tested claude_code) $(tested grok) $(tested antigravity) $(tested codex)" = "$(listed claude_code) $(listed grok) $(listed antigravity) $(listed_codex)" ] || fail "release.toml에 시험한 에이전트 CLI의 판: $(cat "$DIST/release.toml")"
out_has "Tested with: Claude Code $(tested claude_code), Grok $(tested grok), Antigravity CLI $(tested antigravity)" || fail "시험한 에이전트 CLI의 판을 알린다"
}
out_has "Start: porchr ui" || fail "다음에 할 것"
out_no_hangul || fail "영어 출력에 한글이 없다 (처음 깔기): $(cat "$TMP/out")"
[ ! -e "$H/.zshrc" ] && [ ! -e "$H/.bashrc" ] && [ ! -e "$H/.profile" ] || fail "셸 설정 파일을 만들거나 고치면 안 된다"
[ ! -e "$H/.config" ] || fail "~/.config에 쓰면 안 된다"
[ ! -e "$H/.local/state" ] || fail "깔기만으로는 기록 폴더가 생기지 않는다"
[ -z "$(find "$H" -name '.*.new.*' -o -name '.*.old.*')" ] || fail "임시 파일이 남으면 안 된다"
pass "처음 깔기 (curl … | sh): ~/.local/bin, 기본 플러그인, 깐 것 목록, PATH·에이전트 CLI 안내, 셸 설정·~/.config·기록은 그대로"

# --- 깐 그대로 porchr ui: 처음 실행 창이 깔린 조작 플러그인 둘(porchr-nvim, porchr-code.keymap) 중에 고르게 하고,
# 화면은 깐 화면 묶음이 그린다 (머리줄 왼쪽 끝의 트리 버튼은 porchr-code statusline). 사용자 tmux에는 닿지 않는다 (따로 소켓, 설정 없음)
if [ -n "$TMUX_BIN" ]; then
  TMI=("$TMUX_BIN" -u -L "porchr-install-$$" -f /dev/null)
  ui_screen() { "${TMI[@]}" capture-pane -p -t ui 2>/dev/null || true; }
  wait_screen() { for _ in $(seq 1 100); do ui_screen | grep -qF -- "$1" && return 0; sleep 0.1; done; ui_screen > "$TMP/out"; return 1; }
  wait_gone() { for _ in $(seq 1 100); do ui_screen | grep -qF -- "$1" || return 0; sleep 0.1; done; ui_screen > "$TMP/out"; return 1; }
  "${TMI[@]}" new-session -d -s ui -x 120 -y 36 -c "$TMP/sandbox" \
    env HOME="$H" PATH="$BASE_PATH" PORCHR_SOCKET="$PORCHR_SOCKET" PORCHR_CLAUDE_BIN="$PORCHR_CLAUDE_BIN" "$BIN/porchr" ui
  wait_screen "How do you want to control porchr-ui?" || fail "깐 그대로 띄우면 처음 실행 창이 조작부터 묻는다"
  ui_screen | grep -qF "porchr-code.keymap" && ui_screen | grep -qF "porchr-nvim" || { ui_screen > "$TMP/out"; fail "고를 것은 깐 조작 플러그인 둘"; }
  ui_screen | grep -qF "Which permission mode should" && { ui_screen > "$TMP/out"; fail "조작 쪽이 먼저다 (권한 모드 질문은 아직 없다)"; }
  "${TMI[@]}" send-keys -t ui Escape
  wait_screen "Which permission mode should" || fail "Esc면 권한 모드 쪽으로"
  "${TMI[@]}" send-keys -t ui Escape
  wait_gone "First run" || fail "Esc면 처음 실행 창이 닫힌다"
  ui_screen | grep -qF "◧" || { ui_screen > "$TMP/out"; fail "깐 화면 묶음의 머리줄(트리 버튼 ◧)"; }
  [ ! -e "$H/.local/state/porchr/setup.json" ] || fail "Esc만 눌렀으면 처음 실행 답을 남기지 않는다: $(cat "$H/.local/state/porchr/setup.json")"
  "${TMI[@]}" kill-server >/dev/null 2>&1 || true
  "$BIN/porchr" stop > /dev/null 2>&1 || true
  [ ! -e "$H/.config" ] || fail "porchr ui가 ~/.config에 쓰면 안 된다"
  pass "깐 그대로 porchr ui: 처음 실행 창이 깔린 조작 둘(porchr-nvim·porchr-code.keymap)을 묻고, 화면은 깐 porchr-code (머리줄 버튼)"
else
  echo "  --  tmux가 없어 깐 그대로 porchr ui 장면은 건너뛴다"
fi

# --- 글 언어: 설정 파일이 없으면 영어 (로케일이 ko여도). 위 장면들도 영어로 본다.
# porchr와 같은 설정 파일의 맨 위 lang = "ko"면 한국어, [표] 안의 lang은 보지 않는다
LC_ALL=ko_KR.UTF-8 LANG=ko_KR.UTF-8 sh "$DIST/install.sh" --help > "$TMP/out" 2>&1 || fail "--help (로케일 ko)"
out_has "porchr installer:" || fail "설정 파일이 없으면 영어 (로케일은 보지 않는다)"
out_no_hangul || fail "영어 출력에 한글이 없다 (--help (로케일 ko)): $(cat "$TMP/out")"
printf '# 한국어\nlang = "ko"\n[ui]\ntheme = "terminal"\n' > "$TMP/ko.toml"
PORCHR_CONFIG="$TMP/ko.toml" sh "$DIST/install.sh" --help > "$TMP/out" 2>&1 || fail "--help (lang = ko)"
out_has "porchr 설치 스크립트:" || fail "lang = ko면 한국어 도움말"
PORCHR_CONFIG="$TMP/ko.toml" run || fail "한국어로 다시 깔기"
out_has "깔았다: porchr $PV, porchr-ui $UV" && out_has "claude(Claude Code)가 없다" && out_has "시작: porchr ui" || fail "lang = ko면 한국어 안내"
PORCHR_CONFIG="$TMP/ko.toml" run --bogus && fail "모르는 인자"
out_has "porchr 설치: 모르는 인자: --bogus" || fail "lang = ko면 한국어 오류"
printf '[ui]\nlang = "ko"\n' > "$TMP/ko-table.toml"
PORCHR_CONFIG="$TMP/ko-table.toml" sh "$DIST/install.sh" --help > "$TMP/out" 2>&1 || fail "--help ([ui] 안의 lang)"
out_has "porchr installer:" || fail "[표] 안의 lang은 맨 위 lang이 아니다"
printf '\357\273\277"lang" = "ko"\n' > "$TMP/ko-bom.toml"
PORCHR_CONFIG="$TMP/ko-bom.toml" sh "$DIST/install.sh" --help > "$TMP/out" 2>&1 || fail "--help (BOM·따옴표 키)"
out_has "porchr 설치 스크립트:" || fail "맨 앞 BOM과 따옴표 친 키도 porchr처럼 읽는다"
mkdir -p "$H/.config/porchr"; printf 'lang = "ko"\n' > "$H/.config/porchr/config.toml"
PORCHR_CONFIG= sh "$DIST/install.sh" --help > "$TMP/out" 2>&1 || fail "--help (빈 PORCHR_CONFIG)"
out_has "porchr installer:" || fail "빈 PORCHR_CONFIG는 porchr처럼 없는 파일이다 (~/.config로 가지 않는다)"
rm -rf "$H/.config"
mkdir -p "$TMP/xdg/porchr"; printf 'lang = "ko"\n' > "$TMP/xdg/porchr/config.toml"
XDG_CONFIG_HOME="$TMP/xdg" sh "$DIST/install.sh" --help > "$TMP/out" 2>&1 || fail "--help (XDG_CONFIG_HOME)"
out_has "porchr 설치 스크립트:" || fail "설정 파일 자리는 porchr와 같다 (XDG_CONFIG_HOME/porchr/config.toml)"
[ ! -e "$H/.config" ] || fail "글 언어를 보려고 ~/.config에 쓰면 안 된다"
pass "글 언어: 설정 파일이 없으면 영어(로케일 ko여도, 한글 없음), 맨 위 lang = ko면 한국어(도움말·안내·오류), [표] 안의 lang은 아니다, BOM·따옴표 키, 빈 PORCHR_CONFIG, XDG_CONFIG_HOME"

# --- claude가 없고 다른 에이전트 CLI가 있으면 기본 에이전트를 바꾸는 줄을 알린다 (둘 다면 grok)
[[ "$PV" == *-* ]] || {
mkdir -p "$TMP/otherbin"
printf '#!/bin/sh\necho fake\n' > "$TMP/otherbin/agy"; chmod +x "$TMP/otherbin/agy"
PATH="$TMP/otherbin:$BASE_PATH" run || fail "다시 깔기 (agy만)"
out_has "claude (Claude Code) not found. To open new sessions with antigravity" && out_has 'default_agent = "antigravity"' || fail "agy만 있으면 antigravity"
cp "$TMP/otherbin/agy" "$TMP/otherbin/grok"
PATH="$TMP/otherbin:$BASE_PATH" run || fail "다시 깔기 (grok·agy)"
out_has 'default_agent = "grok"' || fail "grok이 있으면 grok"
[ ! -e "$H/.config" ] || fail "설정 파일은 쓰지 않는다"
XDG_CONFIG_HOME="$TMP/xdg-en" PATH="$TMP/otherbin:$BASE_PATH" run || fail "다시 깔기 (XDG_CONFIG_HOME)"
out_has "config file ($TMP/xdg-en/porchr/config.toml)" || fail "설정 파일 자리는 porchr와 같다"
# 그 에이전트들을 모르는 판을 깔면(release.toml에 칸이 없다) 그 줄을 알리지 않는다: 그 판은 모르는 칸이 든 설정 파일을 읽지 못한다
cp -R "$DIST" "$TMP/dist-old"; sed -i '' '/^grok = /d; /^antigravity = /d' "$TMP/dist-old/release.toml"
PORCHR_RELEASE_URL="file://$TMP/dist-old" PATH="$TMP/otherbin:$BASE_PATH" sh "$DIST/install.sh" > "$TMP/out" 2>&1 || fail "칸이 없는 옛 release.toml"
out_has "porchr uses an installed Claude Code" && ! out_has "default_agent" && ! out_has "Grok" || fail "옛 판에는 Claude Code만"
# Codex도 같다: 그것을 아는 판에서만 알린다
rm "$TMP/otherbin/grok" "$TMP/otherbin/agy"; printf '#!/bin/sh\necho fake\n' > "$TMP/otherbin/codex"; chmod +x "$TMP/otherbin/codex"
cp -R "$DIST" "$TMP/dist-codex-"; sed -i '' 's/^codex = .*/codex = ""/' "$TMP/dist-codex-/release.toml"
awk '/^\[\[release\]\]/{n++} !(n==1 && /^codex = /); /^\[\[release\]\]/ && n==1{print "codex = \"0.180.0\""}' "$ROOT/install/releases.toml" > "$TMP/list-codex.toml"
PORCHR_RELEASE_LIST="$TMP/list-codex.toml" PORCHR_CODE_DIR="$CODE_SRC" PORCHR_UI_DIR="$UI_SRC" bash "$ROOT/install/package.sh" --out "$TMP/dist-codex-0.180.0" --prebuilt > "$TMP/package-codex.log" 2>&1 || fail "릴리스 목록에 codex가 있는 판: $(tail -3 "$TMP/package-codex.log")"
grep -qx 'codex = "0.180.0"' "$TMP/dist-codex-0.180.0/release.toml" || fail "시험한 Codex CLI의 판을 release.toml에 옮긴다"
for known in "" 0.180.0; do
  PORCHR_RELEASE_URL="file://$TMP/dist-codex-$known" PATH="$TMP/otherbin:$BASE_PATH" sh "$DIST/install.sh" > "$TMP/out" 2>&1 || fail "codex만 (release.toml codex = \"$known\")"
  if [ -n "$known" ]; then
    out_has 'default_agent = "codex"' && out_has "Codex CLI $known" || fail "codex만 있으면 codex: $(cat "$TMP/out")"
  else
    ! out_has "default_agent" && ! out_has "Codex" || fail "Codex를 모르는 판에는 알리지 않는다: $(cat "$TMP/out")"
  fi
done
pass "claude 없이 다른 에이전트 CLI만 있으면 default_agent 줄을 알린다 (설정 파일 자리대로, 그것을 모르는 판이면 빼고)"
}

# --- PATH에 있고 claude도 있으면 안내가 없다
printf '#!/bin/sh\necho fake\n' > "$TMP/fakebin/claude"; chmod +x "$TMP/fakebin/claude"
PATH="$BIN:$TMP/fakebin:$BASE_PATH" run || fail "다시 깔기"
out_has "is not on PATH" && fail "PATH에 있으면 안내하지 않는다"
out_has "claude (Claude Code) not found" && fail "claude가 있으면 안내하지 않는다"
out_has "The running core" && fail "코어가 없으면 그 말도 없다"
out_no_hangul || fail "영어 출력에 한글이 없다 (다시 깔기): $(cat "$TMP/out")"
pass "PATH에 있고 claude가 있으면 안내 없이"

# --- porchr-code가 없던 설치에서 다시 깔기 (화면 묶음을 깔기 전의 설치 스크립트로 깐 사람): 깐 것 목록에 porchr-code가 없다
rm -rf "$CODE"
grep -v -e "^porchr_code = " -e "\"$CODE\"," "$RECEIPT" > "$RECEIPT.old" && mv "$RECEIPT.old" "$RECEIPT"
grep -q "porchr-code" "$RECEIPT" && fail "옛 설치 흉내: 목록에 porchr-code가 없어야 한다"
run || fail "옛 설치에서 다시 깔기"
[ -f "$CODE/porchr-bundle.toml" ] || fail "옛 설치에서 다시 깔면 화면 묶음이 새로 깔린다"
grep -qF "\"$CODE\"," "$RECEIPT" && grep -q "^porchr_code = \"$CV\"" "$RECEIPT" || fail "깐 것 목록에 porchr-code가 더해진다: $(cat "$RECEIPT")"
pass "porchr-code가 없던 설치에서 다시 깔기: 화면 묶음이 새로 깔리고 깐 것 목록에 더해진다"

# --- 업그레이드: 도는 코어와 도는 턴은 그대로
# 같은 바이너리를 다음 판(…-next)인 척 묶는다 (판 번호는 release.toml과 묶음 이름으로만 고른다)
NEXT="$TMP/dist-next"; NPV="$PV-next"; mkdir -p "$NEXT" "$TMP/repack"
T="$(sed -n 's/^targets = \["\(.*\)"\]/\1/p' "$DIST/release.toml")"
tar -xzf "$DIST/porchr-$PV-$T.tar.gz" -C "$TMP/repack"
mv "$TMP/repack/porchr-$PV-$T" "$TMP/repack/porchr-$NPV-$T"
(cd "$TMP/repack" && COPYFILE_DISABLE=1 tar -czf "$NEXT/porchr-$NPV-$T.tar.gz" "porchr-$NPV-$T")
cp "$DIST/porchr-ui-"*.tar.gz "$DIST/porchr-nvim-"*.tar.gz "$DIST/porchr-code-"*.tar.gz "$DIST/install.sh" "$NEXT/"
sed "s/^porchr = \".*\"/porchr = \"$NPV\"/" "$DIST/release.toml" > "$NEXT/release.toml"
(cd "$NEXT" && shasum -a 256 *.tar.gz release.toml install.sh > SHA256SUMS)
export PORCHR_FAKE_DELAY=0.4
SID="$("$BIN/porchr" new --cwd "$TMP/sandbox")"
PID="$(pgrep -f "^$BIN/porchr daemon" | head -1)"
[ -n "$PID" ] || fail "깐 porchr가 코어를 띄워야 한다"
"$BIN/porchr" prompt "$SID" "업그레이드하는 동안 도는 턴" --wait > "$TMP/turn.out" 2>&1 &
TURN=$!
for _ in $(seq 1 50); do "$BIN/porchr" status --json | grep -q '"inTurn":1' && break; sleep 0.1; done
"$BIN/porchr" status --json | grep -q '"inTurn":1' || fail "턴이 돌고 있어야 한다"
OLD_INODE="$(inode "$BIN/porchr")"
PORCHR_RELEASE_URL="file://$NEXT" sh "$NEXT/install.sh" > "$TMP/out" 2>&1 || fail "업그레이드"
[ "$(inode "$BIN/porchr")" != "$OLD_INODE" ] || fail "새 파일로 바꿔야 한다 (도는 바이너리를 덮어쓰지 않는다)"
kill -0 "$PID" 2>/dev/null || fail "도는 코어를 끄면 안 된다"
out_has "The running core (version $PV, turns running: 1) is left alone" || fail "도는 코어와 버전이 다르면 알린다"
grep -q "^porchr = \"$NPV\"" "$RECEIPT" || fail "깐 것 목록의 판"
wait "$TURN" || fail "도는 턴은 끝까지 가야 한다: $(cat "$TMP/turn.out")"
[ "$(pgrep -f "^$BIN/porchr daemon" | head -1)" = "$PID" ] || fail "코어는 같은 프로세스 그대로"
unset PORCHR_FAKE_DELAY
pass "업그레이드: 도는 코어·도는 턴은 그대로, 새 파일로 바꾸기, 버전 차이 안내"

# --- 도는 코어가 있으면 지우지 않는다
run --uninstall && fail "코어가 돌면 지우기를 멈춰야 한다"
out_has "The core is running" && out_has "porchr stop" || fail "그 까닭과 할 일을 알린다"
[ -x "$BIN/porchr" ] || fail "멈췄으면 아무것도 지우지 않는다"
"$BIN/porchr" stop > /dev/null
pass "도는 코어가 있으면 지우지 않는다"

# --- 지우기: 깐 것만, 기록과 설정은 남긴다
mkdir -p "$H/.config/porchr"; echo '[ui]' > "$H/.config/porchr/config.toml"
echo "다른 것" > "$BIN/other-tool"
run --uninstall || fail "지우기"
[ ! -e "$BIN/porchr" ] && [ ! -e "$BIN/porchr-ui" ] && [ ! -e "$PLUG" ] && [ ! -e "$RECEIPT" ] || fail "깐 것을 지워야 한다"
[ ! -e "$CODE" ] || fail "화면 묶음도 지워야 한다"
[ -f "$BIN/other-tool" ] || fail "깔지 않은 것은 남긴다"
[ -d "$H/.local/state/porchr/sessions" ] && [ -f "$H/.config/porchr/config.toml" ] || fail "기록과 설정은 남긴다"
out_has "rm -rf ~/.local/state/porchr ~/.config/porchr" || fail "기록·설정까지 지우는 명령을 보여 준다"
[ ! -e "$H/.local/share/porchr" ] || fail "빈 데이터 폴더는 치운다"
pass "지우기: 깐 것만 (기록·설정·다른 파일은 남김), 다 지우는 명령 안내"

# --- 링크는 건드리지 않는다 (개발 빌드를 이어 둔 사람)
ln -s "$ROOT/target/release/porchr" "$BIN/porchr"
run || fail "링크가 있을 때 깔기"
[ -L "$BIN/porchr" ] && [ "$(readlink "$BIN/porchr")" = "$ROOT/target/release/porchr" ] || fail "링크는 그대로 둔다"
out_has "skipped ~/.local/bin/porchr: a symlink, left alone" || fail "건너뛴 것을 알린다"
grep -qF "\"$BIN/porchr\"," "$RECEIPT" && fail "건너뛴 것은 깐 것 목록에 없다"
run --uninstall || fail "지우기"
[ -L "$BIN/porchr" ] || fail "지우기도 링크는 건드리지 않는다"
rm "$BIN/porchr"
pass "링크(개발 빌드)는 깔기도 지우기도 건드리지 않는다"

# --- 체크섬이 맞지 않으면 아무것도 깔지 않는다
BAD="$TMP/dist-bad"; cp -R "$DIST" "$BAD"
printf 'x' >> "$BAD/porchr-ui-$UV-$T.tar.gz"
PORCHR_RELEASE_URL="file://$BAD" sh "$BAD/install.sh" > "$TMP/out" 2>&1 && fail "깨진 파일이면 멈춰야 한다"
out_has "Checksum mismatch" || fail "체크섬 안내"
[ ! -e "$BIN/porchr" ] || fail "깨졌으면 하나도 깔지 않는다"
pass "체크섬이 맞지 않으면 아무것도 깔지 않는다"

# --- Linux는 바이너리가 없다, 버전이 다른 릴리스
printf '#!/bin/sh\n[ "$1" = -s ] && echo Linux || echo x86_64\n' > "$TMP/fakebin/uname"; chmod +x "$TMP/fakebin/uname"
PATH="$TMP/fakebin:$BASE_PATH" run && fail "Linux에서 바이너리로 깔면 안 된다"
out_has "No Linux binaries" && out_has "--from-source" || fail "Linux 안내"
rm "$TMP/fakebin/uname"
run --version 9.9.9 && fail "주소의 릴리스와 --version이 다르면 멈춘다"
out_has "is the porchr $PV release (--version 9.9.9)" || fail "--version 안내"
run --bogus && fail "모르는 인자"
pass "Linux는 --from-source 안내, --version이 다르면 멈춤, 모르는 인자"

# --- 소스에서: 묶음 폴더의 세 저장소 (이미 빌드했으면 빠르다)
PATH="$CARGO_DIR:$BASE_PATH" CARGO_HOME="$REAL_CARGO_HOME" run --from-source --source-dir "$BUNDLE" || fail "--from-source"
[ "$("$BIN/porchr" --version)" = "porchr $PV" ] && [ -f "$PLUG/porchr-plugin.toml" ] || fail "소스에서 깐 것"
[ ! -e "$PLUG/.git" ] || fail "플러그인 폴더에 .git을 넣지 않는다"
[ -f "$CODE/porchr-bundle.toml" ] && [ ! -e "$CODE/.git" ] || fail "소스에서도 화면 묶음을 (.git 없이) 깐다"
grep -q "^porchr_code = \"$CV\"" "$RECEIPT" || fail "소스에서 깐 porchr-code 판: $(cat "$RECEIPT")"
grep -q "^from = \"source:$BUNDLE\"" "$RECEIPT" || fail "깐 곳: $(cat "$RECEIPT")"
run --uninstall || fail "지우기"
pass "--from-source --source-dir (cargo build --release --locked)"

# --- 깔 자리에 남의 것이 있을 때, 지우기, 안내 명령, 묶기 ---
# 바이너리 자리가 폴더면(묶음 폴더에서 PORCHR_BIN_DIR=. 같은 실수) 아무것도 바꾸지 않고 멈춘다
B2="$TMP/bundle"; mkdir -p "$B2/porchr/.git" "$B2/porchr-ui/src"; echo keep > "$B2/porchr/.git/HEAD"
(cd "$B2" && PORCHR_BIN_DIR=. PORCHR_RELEASE_URL="file://$DIST" sh "$DIST/install.sh" > "$TMP/out" 2>&1) && fail "바이너리 자리가 폴더면 멈춰야 한다"
out_has "is not a file" || fail "까닭: $(cat "$TMP/out")"
[ -f "$B2/porchr/.git/HEAD" ] && [ -d "$B2/porchr-ui/src" ] || fail "그 폴더를 건드리면 안 된다"
[ ! -e "$PLUG" ] && [ ! -e "$CODE" ] && [ ! -e "$RECEIPT" ] || fail "멈췄으면 하나도 깔지 않는다"
# 플러그인 자리의 남의 폴더(깐 것 목록에 없거나 .git이 있는 것)는 건드리지 않는다
mkdir -p "$PLUG/.git"; echo "-- 고치는 중" > "$PLUG/wip.lua"
run || fail "깔기"
[ -f "$PLUG/wip.lua" ] && [ -d "$PLUG/.git" ] || fail "남의 플러그인 폴더를 지우면 안 된다"
out_has "skipped ~/.local/share/porchr/plugins/porchr-nvim: not installed by this script" || fail "건너뛴 것을 알린다"
grep -qF "\"$PLUG\"," "$RECEIPT" && fail "건너뛴 플러그인은 깐 것 목록에 없다"
[ -x "$BIN/porchr" ] || fail "바이너리는 깐다"
# 깐 뒤에 .git이 생긴 것(그 자리에서 고치기 시작)도 다시 깔기·지우기가 건드리지 않는다
rm -rf "$PLUG"; run || fail "깔기"; mkdir -p "$PLUG/.git"
run || fail "다시 깔기"; [ -d "$PLUG/.git" ] || fail ".git이 생긴 플러그인 폴더는 바꾸지 않는다"
out_has "a working copy (.git), left alone" || fail ".git 작업본이라 건너뛴 까닭"
grep -qF "\"$PLUG\"," "$RECEIPT" && fail "건너뛰면 그 폴더는 이제 사용자 것이라 깐 것 목록에서 빠진다"
run --uninstall || fail "지우기"; [ -d "$PLUG/.git" ] || fail ".git이 있으면 지우지 않는다"
rm -rf "$PLUG"
# 화면 묶음 자리의 작업본(.git)도 그대로: 개발 중인 porchr-code를 거기 둔 사람
run || fail "깔기"; run --uninstall || fail "지우기"
mkdir -p "$CODE/.git"; echo "-- 고치는 중" > "$CODE/wip.lua"
run || fail "화면 묶음 작업본이 있을 때 깔기"
[ -f "$CODE/wip.lua" ] && [ -d "$CODE/.git" ] || fail "화면 묶음 자리의 남의 폴더를 바꾸면 안 된다"
out_has "skipped ~/.local/share/porchr/plugins/porchr-code: not installed by this script" || fail "건너뛴 화면 묶음을 알린다"
grep -qF "\"$CODE\"," "$RECEIPT" && fail "건너뛴 화면 묶음은 깐 것 목록에 없다"
run --uninstall || fail "지우기"; [ -d "$CODE/.git" ] || fail "화면 묶음 작업본은 지우지 않는다"
rm -rf "$CODE"
# 깐 것 목록이 없으면 이름만 보고 지우지 않는다 (깐 것만)
run || fail "깔기"; rm "$RECEIPT"
run --uninstall || fail "목록 없이 지우기"
[ -x "$BIN/porchr" ] && [ -d "$PLUG" ] || fail "목록이 없으면 아무것도 지우지 않는다"
[ -d "$CODE" ] || fail "목록이 없으면 화면 묶음도 지우지 않는다"
out_has "No install record" || fail "손으로 지우는 법을 알린다"
out_has "rm -rf ~/.local/share/porchr/plugins/porchr-code" || fail "손으로 지우는 명령에 화면 묶음도"
rm -rf "$BIN/porchr" "$BIN/porchr-ui" "$PLUG" "$CODE"
# 다 지우는 명령: PORCHR_CONFIG(파일)의 폴더를 지우라고 하지 않는다, 띄어쓰기가 든 경로는 따옴표
run || fail "깔기"
PORCHR_CONFIG="$H/.config/porchr.toml" PORCHR_STATE_DIR="$TMP/my state" run --uninstall || fail "지우기"
grep -q "rm -rf" "$TMP/out" || fail "명령을 보여 준다"
grep "rm -rf" "$TMP/out" | grep -qE "~/\.config( |$)" && fail "~/.config 전체를 지우라고 하면 안 된다: $(grep 'rm -rf' "$TMP/out")"
grep "rm -rf" "$TMP/out" | grep -qF "'$TMP/my state'" || fail "띄어쓰기가 든 경로는 따옴표로: $(grep 'rm -rf' "$TMP/out")"
out_has "$H/.config/porchr.toml" || out_has "~/.config/porchr.toml" || fail "설정 파일 자리를 알린다"
# 다른 bin 폴더에 깐 코어가 돌면, 환경 변수 없이 지워도 멈춘다 (깐 것 목록의 porchr로 묻는다)
PORCHR_BIN_DIR="$H/opt/bin" run || fail "깔기"
"$H/opt/bin/porchr" new --cwd "$TMP/sandbox" > /dev/null
run --uninstall && fail "도는 코어가 있으면 멈춰야 한다"
[ -x "$H/opt/bin/porchr" ] || fail "도는 코어의 바이너리를 지우면 안 된다"
"$H/opt/bin/porchr" stop > /dev/null
run --uninstall || fail "지우기"; [ ! -e "$H/opt/bin/porchr" ] || fail "코어를 끈 뒤에는 지운다"
# 인자 충돌, 받다가 끊긴 스크립트
run --uninstall --from-source && fail "--uninstall과 --from-source는 같이 쓰지 않는다"
# 마지막 줄(main 부르기)만 빠진 것: 본문이 함수 안에 있어야 아무것도 하지 않는다
sed '$d' "$DIST/install.sh" | PORCHR_RELEASE_URL="file://$DIST" sh > "$TMP/out" 2>&1 || true
[ ! -e "$BIN/porchr" ] && [ ! -e "$RECEIPT" ] || fail "받다가 끊긴 스크립트는 아무것도 하지 않는다"
# 묶기는 빈 폴더에만, 태그 판과 소스 판이 다르면 멈춘다
mkdir -p "$TMP/notempty/zz"
bash "$ROOT/install/package.sh" --out "$TMP/notempty" --prebuilt > "$TMP/out" 2>&1 && fail "비어 있지 않은 --out이면 멈춘다"
bash "$ROOT/install/package.sh" --out "$TMP/dist-x" --prebuilt --expect-version 9.9.9 > "$TMP/out" 2>&1 && fail "태그 판이 소스 판과 다르면 멈춘다"
out_has "9.9.9" || fail "태그 판이 다른 까닭"
pass "바이너리 자리가 폴더면 멈춤, 남의 플러그인 폴더·.git은 그대로, 목록 없으면 지우지 않음, 다 지우는 명령, 다른 bin 폴더의 도는 코어, 인자 충돌, 끊긴 스크립트, 묶기"

INSTALL_PASSED=1
echo PASS
