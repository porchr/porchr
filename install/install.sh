#!/bin/sh
# porchr 설치 스크립트. porchr(코어·CLI), porchr-ui, 기본 플러그인 porchr-nvim, 화면 묶음 porchr-code를
# 서로 맞는 버전으로 깐다.
#
#   curl -fsSL https://github.com/porchr/porchr/releases/latest/download/install.sh | sh
#   curl -fsSL https://github.com/porchr/porchr/releases/latest/download/install.sh | sh -s -- --version 0.1.0
#   sh install.sh --from-source                  # cargo로 빌드해서 깐다 (Linux는 이것만, 바이너리가 없다)
#   sh install.sh --from-source --source-dir DIR # DIR 안에 나란히 둔 porchr·porchr-ui·porchr-nvim·porchr-code로 (받지 않는다)
#   sh install.sh --uninstall                    # 깐 것만 지운다 (기록·설정은 남긴다)
#
# 깔리는 곳: ~/.local/bin/porchr, ~/.local/bin/porchr-ui, ~/.local/share/porchr/plugins/porchr-nvim/·porchr-code/ (porchr-ui가 찾는 곳),
#   깐 것의 목록 ~/.local/share/porchr/install.toml (--uninstall은 여기 적힌 것만 지운다)
# 업그레이드는 다시 돌리면 된다 (`porchr update`가 이 스크립트를 --version·PORCHR_BIN_DIR·PORCHR_DATA_DIR로 돌린다). 돌고 있는 코어는 건드리지 않는다 (끄면 도는 턴이 끊긴다). 새 코어는 사용자가 porchr stop 한 뒤부터
# 건드리지 않는 것: 셸 설정 파일, ~/.config, 기록 (사용자의 설정·기록은 고쳐 쓰지 않는다), 링크, 이 스크립트가 깔지 않은 플러그인 폴더와 .git이 있는 폴더.
# 에이전트 CLI(Claude Code·Grok·Antigravity)는 깔지 않는다 (사용자와 에이전트 회사 사이에 끼지 않는다)
#
# 환경 변수: PORCHR_RELEASE_URL (릴리스 자산이 있는 주소, file:// 도 된다), PORCHR_BIN_DIR (기본 ~/.local/bin),
#   PORCHR_DATA_DIR·XDG_DATA_HOME (porchr-ui와 같다), PORCHR_GIT_URL (--from-source가 받는 곳, 기본 https://github.com/porchr)
#
# 본문은 맨 끝의 main 한 줄이 부른다: curl … | sh 가 받다가 끊겨도 반쯤 돌지 않는다
set -eu

say() { printf '%s\n' "$*"; }
die() { printf '%s: %s\n' "$(m 'porchr 설치' 'porchr install')" "$*" >&2; exit 1; }
has() { command -v "$1" >/dev/null 2>&1; }

# 글 언어: porchr와 같은 설정 파일의 맨 위 lang = "ko"면 한국어, 아니면 영어. 로케일은 보지 않는다.
# 설정 파일 자리는 porchr와 같다 (PORCHR_CONFIG > XDG_CONFIG_HOME/porchr > ~/.config/porchr). 첫 [표] 앞의 lang 줄만 본다
KO=0 CONFIG=""
pick_lang() {
  # 빈 PORCHR_CONFIG도 porchr처럼 그 자리(없는 파일)로 본다 → 영어
  if [ "${PORCHR_CONFIG+set}" = set ]; then f=$PORCHR_CONFIG
  elif [ -n "${XDG_CONFIG_HOME:-}" ]; then f=$XDG_CONFIG_HOME/porchr/config.toml
  elif [ -n "${HOME:-}" ]; then f=$HOME/.config/porchr/config.toml
  else return 0; fi
  CONFIG=$f
  [ -f "$f" ] || return 0
  # 맨 앞 BOM은 떼고(TOML 읽기와 같다), 따옴표 친 키("lang")도 본다
  bom=$(printf '\357\273\277')
  v=$(sed -n -e "1s/^$bom//" -e '/^[[:space:]]*\[/q' \
    -e "s/^[[:space:]]*[\"']\{0,1\}lang[\"']\{0,1\}[[:space:]]*=[[:space:]]*[\"']\([A-Za-z-]*\)[\"'].*/\\1/p" "$f" 2>/dev/null | head -n 1)
  if [ "$v" = ko ]; then KO=1; fi
}
# 두 언어 글: m "한국어" "English"
m() { if [ "$KO" = 1 ]; then printf '%s' "$1"; else printf '%s' "$2"; fi; }

# curl … | sh 로 돌면 $0이 파일이 아니라서 글을 여기에 둔다
usage() {
  if [ "$KO" = 1 ]; then
    cat <<'EOF'
porchr 설치 스크립트: porchr, porchr-ui, porchr-nvim, porchr-code를 서로 맞는 버전으로 깐다

  sh install.sh                      최신 릴리스 (macOS arm64·x86_64)
  sh install.sh --version 0.1.0      그 릴리스
  sh install.sh --from-source        cargo로 빌드 (Linux는 이것만). --source-dir DIR: DIR의 porchr·porchr-ui·porchr-nvim·porchr-code로
  sh install.sh --uninstall          깐 것만 지운다 (기록·설정은 남긴다)

깔리는 곳: ~/.local/bin/{porchr,porchr-ui}, ~/.local/share/porchr/plugins/{porchr-nvim,porchr-code}/
다시 돌리면 업그레이드다. 돌고 있는 코어는 건드리지 않는다 (도는 턴이 없을 때 porchr stop).
셸 설정 파일, ~/.config, 기록은 건드리지 않고 에이전트 CLI(Claude Code·Grok·Antigravity)는 깔지 않는다.
설치 스크립트의 글은 설정 파일(~/.config/porchr/config.toml) 맨 위 lang을 따른다.
EOF
    return 0
  fi
  cat <<'EOF'
porchr installer: installs porchr, porchr-ui, porchr-nvim and porchr-code at matching versions

  sh install.sh                      latest release (macOS arm64·x86_64)
  sh install.sh --version 0.1.0      that release
  sh install.sh --from-source        build with cargo (the only way on Linux). --source-dir DIR: use porchr·porchr-ui·porchr-nvim·porchr-code in DIR
  sh install.sh --uninstall          remove only what this script installed (keeps history and settings)

Installs to: ~/.local/bin/{porchr,porchr-ui}, ~/.local/share/porchr/plugins/{porchr-nvim,porchr-code}/
Run it again to upgrade. A running core is left alone (run porchr stop when no turn is running).
Doesn't touch shell config files, ~/.config or history, and doesn't install an agent CLI (Claude Code, Grok, Antigravity).
Messages follow lang at the top of the settings file (~/.config/porchr/config.toml): lang = "ko" for Korean.
EOF
}

# "키 = 값" 한 줄의 값 (따옴표는 뗀다). 이 스크립트가 읽는 TOML은 package.sh와 이 스크립트가 쓴 것뿐이다
toml_get() { sed -n "s/^$2 *= *\"\{0,1\}\([^\"]*\)\"\{0,1\} *\$/\1/p" "$1" | head -n 1; }

# 깐 것 목록의 files = [ … ] 줄들
receipt_files() { sed -n '/^files = \[/,/^\]/s/^ *"\(.*\)",\{0,1\} *$/\1/p' "$1"; }

# 돌고 있는 코어 (porchr status --json): CORE_RUNNING=1이면 CORE_VERSION, CORE_IN_TURN, CORE_SESSIONS
core_status() {
  CORE_RUNNING=0 CORE_VERSION="" CORE_IN_TURN=0 CORE_SESSIONS=0
  [ -x "$1" ] || return 0
  j=$("$1" status --json 2>/dev/null) || return 0
  case "$j" in *'"running":true'*) CORE_RUNNING=1 ;; *) return 0 ;; esac
  CORE_VERSION=$(printf '%s' "$j" | sed -n 's/.*"core":{[^}]*"version":"\([^"]*\)".*/\1/p')
  CORE_IN_TURN=$(printf '%s' "$j" | sed -n 's/.*"inTurn":\([0-9]*\).*/\1/p')
  CORE_SESSIONS=$(printf '%s' "$j" | sed -n 's/.*"sessions":\([0-9]*\).*/\1/p')
  : "${CORE_VERSION:=$(m 모름 unknown)}" "${CORE_IN_TURN:=?}" "${CORE_SESSIONS:=?}"
}

# ~/… 로 보여 준다
show() { case "$1" in "$HOME"/*) printf '~%s' "${1#"$HOME"}" ;; *) printf '%s' "$1" ;; esac; }
# 셸에 그대로 붙여 넣어도 되는 모양: 흔한 글자뿐이면 ~/…, 아니면 따옴표로 감싼 전체 경로
shq() {
  case "$1" in
    *[!A-Za-z0-9_./@%+,:=-]*) printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")" ;;
    *) show "$1" ;;
  esac
}

# 이 스크립트가 깐 플러그인 폴더라 바꾸거나 지워도 되나: 깐 것 목록에 있고 .git이 없을 때만 (고치는 중인 작업본을 지키려고)
plugin_ours() { [ -f "$RECEIPT" ] && receipt_files "$RECEIPT" | grep -qxF "$1" && [ ! -e "$1/.git" ]; }

# ---------------------------------------------------------------- 지우기
uninstall() {
  if [ ! -f "$RECEIPT" ]; then
    say "$(m "깐 것 목록이 없다 ($(show "$RECEIPT")). 이 스크립트가 깐 것인지 알 수 없어서 아무것도 지우지 않는다. 지우려면 손으로:" \
      "No install record ($(show "$RECEIPT")). Can't tell whether this script installed these, so nothing was removed. To remove them by hand:")"
    for f in "$BIN_DIR/porchr" "$BIN_DIR/porchr-ui" "$PLUGINS_DIR/porchr-nvim" "$PLUGINS_DIR/porchr-code"; do
      if [ -e "$f" ] || [ -L "$f" ]; then say "  rm -rf $(shq "$f")"; fi
    done
    return 0
  fi
  LIST=$(receipt_files "$RECEIPT")
  # 도는 코어는 목록에 있는 porchr로 묻는다 (PORCHR_BIN_DIR을 바꿔 깔았어도). 코어가 돌면 지우지 않는다:
  # 지운 바이너리로는 porchr stop을 할 수 없고, 도는 코어가 띄우는 porchr mcp도 사라진다
  core_bin=$(printf '%s\n' "$LIST" | grep '/porchr$' | head -n 1 || true)
  core_status "${core_bin:-$BIN_DIR/porchr}"
  if [ "$CORE_RUNNING" = 1 ]; then
    die "$(m "코어가 돌고 있다 (버전 $CORE_VERSION, 세션 ${CORE_SESSIONS}개, 도는 턴 ${CORE_IN_TURN}개). 도는 턴이 없을 때 porchr stop 한 뒤 다시 돌린다" \
      "The core is running (version $CORE_VERSION, sessions: $CORE_SESSIONS, turns running: $CORE_IN_TURN). Run porchr stop when no turn is running, then run this again")"
  fi
  printf '%s\n' "$LIST" | while IFS= read -r f; do
    [ -n "$f" ] || continue
    if [ -L "$f" ]; then say "  $(m 건너뜀 skipped) $(show "$f"): $(m "링크라 건드리지 않는다" "a symlink, left alone")"; continue; fi
    [ -e "$f" ] || continue
    case "$f" in
      */porchr|*/porchr-ui)
        if [ ! -f "$f" ]; then say "  $(m 건너뜀 skipped) $(show "$f"): $(m "파일이 아니다" "not a file")"; continue; fi
        rm -f "$f" ;;
      */porchr-nvim|*/porchr-code)
        if [ ! -d "$f" ] || [ -e "$f/.git" ]; then say "  $(m 건너뜀 skipped) $(show "$f"): $(m "고치는 중인 폴더(.git)이거나 폴더가 아니다" "a working copy (.git) or not a folder")"; continue; fi
        rm -rf "$f" ;;
      *) say "  $(m 건너뜀 skipped) $(show "$f"): $(m "이 스크립트가 까는 이름이 아니다" "not a name this script installs")"; continue ;;
    esac
    say "  $(m 지웠다 removed) $(show "$f")"
  done
  rm -f "$RECEIPT"
  rmdir "$PLUGINS_DIR" "$DATA_DIR" 2>/dev/null || true
  if [ -n "${PORCHR_CONFIG:-}" ]; then
    say "$(m "porchr를 지웠다. 기록($(show "$STATE_DIR"))과 설정 파일($(show "$PORCHR_CONFIG"), 옆의 init.lua·themes/도)은 남겼다. 기록까지 지우려면:" \
      "Removed porchr. Kept history ($(show "$STATE_DIR")) and the settings file ($(show "$PORCHR_CONFIG"), and init.lua·themes/ next to it). To remove history too:")"
    say "  rm -rf $(shq "$STATE_DIR")"
  else
    say "$(m "porchr를 지웠다. 기록($(show "$STATE_DIR"))과 설정($(show "$CONFIG_DIR"))은 남겼다. 그것까지 지우려면:" \
      "Removed porchr. Kept history ($(show "$STATE_DIR")) and settings ($(show "$CONFIG_DIR")). To remove them too:")"
    say "  rm -rf $(shq "$STATE_DIR") $(shq "$CONFIG_DIR")"
  fi
}

# ---------------------------------------------------------------- 받기 (바이너리)
# curl의 --retry는 쓰지 않는다: macOS 27.3의 curl(8.14.1)은 그것을 주면 받지 못했거나 도중에 끊겼어도 0으로 끝난다 (~/.curlrc의 것도 0으로 끈다).
# 다시 받는 때는 --retry와 같다: 이름을 찾지 못함(5·6), 시간 초과(28), 서버가 잠깐 안 됨(408·429·500·502·503·504)
fetch() { # 주소 파일
  tries=0
  while :; do
    code=0; http=$(curl -fsSL --retry 0 --proto '=https,file' -w '%{http_code}' -o "$2" "$1") || code=$?
    [ "$code" != 0 ] || return 0
    case "$code:$http" in
      5:*|6:*|28:*|22:408|22:429|22:500|22:502|22:503|22:504) [ "$tries" -ge 3 ] || { sleep $((1 << tries)); tries=$((tries + 1)); continue; } ;;
    esac
    die "$(m "받지 못했다" "Couldn't download"): $1"
  done
}
sha256() { if has shasum; then shasum -a 256 "$1" | cut -d' ' -f1; else sha256sum "$1" | cut -d' ' -f1; fi; }
verify() { # 파일 이름 (SHA256SUMS에 있는 것)
  want=$(awk -v f="$1" '$2 == f || $2 == "*" f { print $1; exit }' "$TMP/SHA256SUMS")
  [ -n "$want" ] || die "$(m "SHA256SUMS에 $1 이 없다" "$1 is not in SHA256SUMS")"
  [ "$(sha256 "$TMP/$1")" = "$want" ] || die "$(m "$1 의 체크섬이 맞지 않는다 (받은 파일이 깨졌다. 다시 돌린다)" "Checksum mismatch for $1 (the download is broken. Run again)")"
}

read_release() {
  has curl || die "$(m "curl이 없다" "curl not found")"
  fetch "$BASE/release.toml" "$TMP/release.toml"
  PV=$(toml_get "$TMP/release.toml" porchr)
  UV=$(toml_get "$TMP/release.toml" porchr_ui)
  NV=$(toml_get "$TMP/release.toml" porchr_nvim)
  CV=$(toml_get "$TMP/release.toml" porchr_code)
  CLAUDE_CODE=$(toml_get "$TMP/release.toml" claude_code)
  GROK=$(toml_get "$TMP/release.toml" grok)
  ANTIGRAVITY=$(toml_get "$TMP/release.toml" antigravity)
  [ -n "$PV" ] && [ -n "$UV" ] && [ -n "$NV" ] && [ -n "$CV" ] || die "$(m "릴리스 목록(release.toml)을 읽지 못했다" "Couldn't read the release list (release.toml)"): $BASE"
  [ -z "$VERSION" ] || [ "$VERSION" = "$PV" ] || die "$(m "$BASE 는 porchr $PV 릴리스다" "$BASE is the porchr $PV release") (--version $VERSION)"
  # latest로 판을 알았으면 나머지는 그 판 주소로 받는다 (받는 사이에 새 릴리스가 나와도 섞이지 않게)
  if [ "$BASE" = "$LATEST" ]; then BASE=https://github.com/porchr/porchr/releases/download/v$PV; fi
}

fetch_binary() {
  case "$(uname -s)" in
    Darwin) ;;
    *) die "$(m "$(uname -s) 바이너리는 없다 (macOS만 확인한다). cargo가 있으면 --from-source로 빌드해서 깐다" \
      "No $(uname -s) binaries (porchr is tested on macOS only). With cargo, build and install with --from-source")" ;;
  esac
  ARCH=$(uname -m)
  # Rosetta로 돈 셸이어도 이 Mac이 Apple 칩이면 arm64를 깐다
  if [ "$ARCH" = x86_64 ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ]; then ARCH=arm64; fi
  case "$ARCH" in
    arm64|aarch64) TARGET=aarch64-apple-darwin ;;
    x86_64) TARGET=x86_64-apple-darwin ;;
    *) die "$(m "이 칩($ARCH)의 바이너리는 없다" "No binaries for this CPU ($ARCH)")" ;;
  esac
  read_release
  grep -q "\"$TARGET\"" "$TMP/release.toml" || die "$(m "porchr $PV 릴리스에 $TARGET 바이너리가 없다" "The porchr $PV release has no $TARGET binaries")"
  say "$(m "porchr $PV 를 받는다" "Downloading porchr $PV") ($TARGET, $BASE)"
  fetch "$BASE/SHA256SUMS" "$TMP/SHA256SUMS"
  for f in "porchr-$PV-$TARGET.tar.gz" "porchr-ui-$UV-$TARGET.tar.gz" "porchr-nvim-$NV.tar.gz" "porchr-code-$CV.tar.gz"; do
    fetch "$BASE/$f" "$TMP/$f"
    verify "$f"
    tar -xzf "$TMP/$f" -C "$TMP"
  done
  cp "$TMP/porchr-$PV-$TARGET/bin/porchr" "$STAGE/bin/porchr"
  cp "$TMP/porchr-ui-$UV-$TARGET/bin/porchr-ui" "$STAGE/bin/porchr-ui"
  cp -R "$TMP/porchr-nvim-$NV" "$STAGE/plugins/porchr-nvim"
  cp -R "$TMP/porchr-code-$CV" "$STAGE/plugins/porchr-code"
  FROM=$BASE
}

# ---------------------------------------------------------------- 빌드 (소스)
# cargo가 쓰는 빌드 폴더 (CARGO_TARGET_DIR, cargo 설정의 build.target-dir까지 따른다)
target_dir() {
  d=$( (cd "$1" && cargo metadata --format-version 1 --no-deps 2>/dev/null) | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
  printf '%s' "${d:-$1/target}"
}

build_source() {
  has cargo || die "$(m "cargo가 없다" "cargo not found") (https://rustup.rs)"
  if [ -n "$SOURCE_DIR" ]; then
    SRC=$(cd "$SOURCE_DIR" && pwd) || die "$(m "폴더가 없다" "No such folder"): $SOURCE_DIR"
  else
    has git || die "$(m "git이 없다" "git not found")"
    read_release
    SRC=$TMP/src
    GIT=${PORCHR_GIT_URL:-https://github.com/porchr}
    for pair in "porchr:$PV" "porchr-ui:$UV" "porchr-nvim:$NV" "porchr-code:$CV"; do
      repo=${pair%%:*} ver=${pair#*:}
      say "$(m 받는다 Cloning): $repo v$ver ($GIT/$repo)"
      git clone -q --depth 1 --branch "v$ver" "$GIT/$repo.git" "$SRC/$repo" 2>/dev/null \
        || git clone -q --depth 1 --branch "v$ver" "$GIT/$repo" "$SRC/$repo" || die "$(m "받지 못했다" "Couldn't clone"): $GIT/$repo v$ver"
    done
  fi
  for f in porchr/Cargo.toml porchr-ui/Cargo.toml porchr-nvim/porchr-plugin.toml porchr-code/porchr-bundle.toml; do
    [ -f "$SRC/$f" ] || die "$(m "$SRC 에 $f 가 없다 (porchr·porchr-ui·porchr-nvim·porchr-code를 나란히 둔다)" "$f not found in $SRC (put porchr·porchr-ui·porchr-nvim·porchr-code side by side)")"
  done
  say "$(m 빌드한다 Building): $(show "$SRC") (cargo build --release, $(m "몇 분 걸린다" "takes a few minutes"))"
  (cd "$SRC/porchr" && cargo build --release --locked -p porchr) || die "$(m "porchr를 빌드하지 못했다" "Couldn't build porchr")"
  (cd "$SRC/porchr-ui" && cargo build --release --locked) || die "$(m "porchr-ui를 빌드하지 못했다" "Couldn't build porchr-ui")"
  for pair in "porchr:$SRC/porchr" "porchr-ui:$SRC/porchr-ui"; do
    name=${pair%%:*} b=$(target_dir "${pair#*:}")/release/${pair%%:*}
    [ -x "$b" ] || die "$(m "빌드한 $name 이 $b 에 없다 (cargo 설정의 build.target을 쓰면 그것을 빼고 다시)" "Built $name not found at $b (if your cargo config sets build.target, remove it and retry)")"
    cp "$b" "$STAGE/bin/$name"
  done
  for p in porchr-nvim porchr-code; do
    mkdir -p "$STAGE/plugins/$p"
    (cd "$SRC/$p" && tar --exclude .git -cf - .) | (cd "$STAGE/plugins/$p" && tar -xf -)
  done
  PV=$("$STAGE/bin/porchr" --version | sed 's/^porchr //')
  UV=$("$STAGE/bin/porchr-ui" --version | sed 's/^porchr-ui //')
  NV=$(toml_get "$STAGE/plugins/porchr-nvim/porchr-plugin.toml" version)
  CV=$(toml_get "$STAGE/plugins/porchr-code/porchr-bundle.toml" version)
  CLAUDE_CODE="" GROK="" ANTIGRAVITY=""
  FROM=source:$SRC
}

# ---------------------------------------------------------------- 깔기
# 바꾸기 전에 다 본다: 바이너리 자리에 파일이 아닌 것(폴더 등)이 있으면 아무것도 바꾸지 않고 멈춘다
preflight() {
  for f in "$BIN_DIR/porchr" "$BIN_DIR/porchr-ui"; do
    if [ ! -L "$f" ] && [ -e "$f" ] && [ ! -f "$f" ]; then
      die "$(m "$(show "$f") 가 파일이 아니다 (폴더 등). 거기에는 깔 수 없어서 아무것도 바꾸지 않았다. 그것을 옮기거나 PORCHR_BIN_DIR을 바꾼다" \
        "$(show "$f") is not a file (a folder etc.). Can't install there, so nothing was changed. Move it or change PORCHR_BIN_DIR")"
    fi
  done
}

# 새 것을 옆에 쓰고 이름을 바꾼다: 도는 프로세스는 옛 파일을 계속 쓰고, 덮어쓴 바이너리의 서명 문제도 없다
put_bin() { # 원본 대상
  if [ -L "$2" ]; then say "  $(m 건너뜀 skipped) $(show "$2"): $(m "링크라 건드리지 않는다" "a symlink, left alone") (→ $(readlink "$2"))"; return 0; fi
  tmp=$(dirname "$2")/.$(basename "$2").new.$$
  rm -f "$tmp"
  cp "$1" "$tmp" && chmod 755 "$tmp" || die "$(m "$(show "$tmp") 에 쓰지 못했다" "Couldn't write $(show "$tmp")")"
  mv -f "$tmp" "$2" || { rm -f "$tmp"; die "$(m "$(show "$2") 를 바꾸지 못했다" "Couldn't replace $(show "$2")")"; }
  INSTALLED="$INSTALLED
  \"$2\","
}

put_plugin() { # 원본 대상
  if [ -L "$2" ]; then say "  $(m 건너뜀 skipped) $(show "$2"): $(m "링크라 건드리지 않는다" "a symlink, left alone") (→ $(readlink "$2"))"; return 0; fi
  if [ -e "$2" ] && ! plugin_ours "$2"; then
    if [ -f "$RECEIPT" ] && receipt_files "$RECEIPT" | grep -qxF "$2"; then why=$(m "고치는 중인 폴더(.git)라 건드리지 않는다" "a working copy (.git), left alone"); else why=$(m "이 스크립트가 깐 것이 아니다" "not installed by this script"); fi
    say "  $(m 건너뜀 skipped) $(show "$2"): $why. $(m "새 판을 쓰려면 그 폴더를 옮기고 다시 돌린다" "To use the new version, move that folder and run again")"
    return 0
  fi
  tmp=$(dirname "$2")/.$(basename "$2").new.$$
  old=$(dirname "$2")/.$(basename "$2").old.$$
  rm -rf "$tmp" "$old"
  cp -R "$1" "$tmp" || die "$(m "$(show "$tmp") 에 쓰지 못했다" "Couldn't write $(show "$tmp")")"
  if [ -e "$2" ]; then mv "$2" "$old" || { rm -rf "$tmp"; die "$(m "$(show "$2") 를 바꾸지 못했다" "Couldn't replace $(show "$2")")"; }; fi
  if ! mv "$tmp" "$2"; then
    [ ! -e "$old" ] || mv "$old" "$2"
    rm -rf "$tmp"
    die "$(m "$(show "$2") 를 바꾸지 못했다 (옛것으로 되돌렸다)" "Couldn't replace $(show "$2") (restored the old one)")"
  fi
  rm -rf "$old"
  INSTALLED="$INSTALLED
  \"$2\","
}

install_staged() {
  "$STAGE/bin/porchr" --version >/dev/null 2>&1 || die "$(m "받은 porchr가 이 컴퓨터에서 돌지 않는다" "The downloaded porchr doesn't run on this computer")"
  preflight
  # 새 바이너리로 묻는다: 새 바이너리도 도는 옛 코어와 말이 통한다 (core.hello)
  core_status "$STAGE/bin/porchr"
  mkdir -p "$BIN_DIR" "$PLUGINS_DIR"
  INSTALLED=""
  put_bin "$STAGE/bin/porchr" "$BIN_DIR/porchr"
  put_bin "$STAGE/bin/porchr-ui" "$BIN_DIR/porchr-ui"
  put_plugin "$STAGE/plugins/porchr-nvim" "$PLUGINS_DIR/porchr-nvim"
  put_plugin "$STAGE/plugins/porchr-code" "$PLUGINS_DIR/porchr-code"

  cat > "$RECEIPT.new.$$" <<EOF
# $(m "porchr 설치 스크립트가 깐 것 (install.sh --uninstall이 읽는다)" "What the porchr installer installed (install.sh --uninstall reads this)")
porchr = "$PV"
porchr_ui = "$UV"
porchr_nvim = "$NV"
porchr_code = "$CV"
from = "$FROM"
installed_at = "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
files = [$INSTALLED
]
EOF
  mv -f "$RECEIPT.new.$$" "$RECEIPT"

  say "$(m 깔았다 Installed): porchr $PV, porchr-ui $UV, porchr-nvim $NV, porchr-code $CV"
  say "  $(show "$BIN_DIR")/porchr, $(show "$BIN_DIR")/porchr-ui, $(show "$PLUGINS_DIR")/porchr-nvim/, $(show "$PLUGINS_DIR")/porchr-code/"
  [ -z "$CLAUDE_CODE" ] || say "  $(m "시험한 에이전트" "Tested with"): Claude Code $CLAUDE_CODE${GROK:+, Grok $GROK}${ANTIGRAVITY:+, Antigravity CLI $ANTIGRAVITY}"

  if [ "$CORE_RUNNING" = 1 ]; then
    if [ "$CORE_VERSION" != "$PV" ] || [ "$MODE" = source ]; then
      say "$(m "도는 코어(버전 $CORE_VERSION, 도는 턴 ${CORE_IN_TURN}개)는 그대로 둔다. 도는 턴이 없을 때 porchr stop 하면 다음 porchr ui가 새 코어를 띄운다" \
        "The running core (version $CORE_VERSION, turns running: $CORE_IN_TURN) is left alone. Run porchr stop when no turn is running, and the next porchr ui starts the new core")"
    fi
  fi
  case ":${PATH:-}:" in
    *":$BIN_DIR:"*) ;;
    *)
      say "$(m "$(show "$BIN_DIR") 가 PATH에 없다. 셸 설정 파일(zsh면 ~/.zshrc)에 이 줄을 더한다 (이 스크립트는 고치지 않는다):" \
        "$(show "$BIN_DIR") is not on PATH. Add this line to your shell config file (~/.zshrc for zsh; this script doesn't edit it):")"
      case "$BIN_DIR" in
        "$HOME"/*) say "  export PATH=\"\$HOME${BIN_DIR#"$HOME"}:\$PATH\"" ;;
        *) say "  export PATH=\"$BIN_DIR:\$PATH\"" ;;
      esac
      ;;
  esac
  found=$(command -v porchr 2>/dev/null || true)
  if [ -n "$found" ] && [ "$found" != "$BIN_DIR/porchr" ]; then
    say "$(m "주의: PATH에서 먼저 찾히는 porchr는 $(show "$found") 다 (이번에 깐 것은 $(show "$BIN_DIR")/porchr)" \
      "Note: the porchr found first on PATH is $(show "$found") (the one just installed is $(show "$BIN_DIR")/porchr)")"
  fi
  if ! has claude; then
    # 새 세션의 에이전트는 설정이 없으면 claude다: 다른 것만 있으면 기본을 바꾸는 줄을 알린다.
    # Grok·Antigravity를 모르는 판(시험한 판이 적혀 있지 않은 릴리스)은 그 줄이 든 설정 파일을 읽지 못한다: Claude Code만 말한다
    other=""
    if has grok; then other=grok; elif has agy; then other=antigravity; fi
    if [ "$MODE" != source ] && [ -z "$GROK" ]; then
      say "$(m "claude(Claude Code)가 없다. porchr는 깔린 Claude Code를 쓴다: https://claude.com/claude-code 에서 깔고 로그인한다" \
        "claude (Claude Code) not found. porchr uses an installed Claude Code: install it from https://claude.com/claude-code and log in")"
    elif [ -n "$other" ]; then
      cfg=$(show "${CONFIG:-$HOME/.config/porchr/config.toml}")
      say "$(m "claude(Claude Code)가 없다. 새 세션을 $other(으)로 열려면 설정 파일($cfg) 맨 위에 이 줄을 둔다:" \
        "claude (Claude Code) not found. To open new sessions with $other, put this line at the top of the config file ($cfg):")"
      say "  default_agent = \"$other\""
    else
      say "$(m "claude(Claude Code)가 없다. porchr는 깔린 에이전트 CLI를 쓴다. 하나를 깔고 로그인한다: Claude Code(https://claude.com/claude-code), Grok(https://x.ai/cli), Antigravity CLI(https://antigravity.google/docs/cli/)" \
        "claude (Claude Code) not found. porchr uses an installed agent CLI. Install one and log in: Claude Code (https://claude.com/claude-code), Grok (https://x.ai/cli) or Antigravity CLI (https://antigravity.google/docs/cli/)")"
    fi
  fi
  say "$(m "시작: porchr ui  (처음 켜면 조작(nvim식·Claude Code식)과 새 세션의 권한 모드를 묻는다)" "Start: porchr ui  (the first time, it asks which controls to use (nvim-like or Claude Code-like) and which permission mode new sessions use)")"
}

main() {
  pick_lang
  MODE=binary VERSION="" SOURCE_DIR="" UNINSTALL=0
  while [ $# -gt 0 ]; do
    case "$1" in
      --version) [ $# -ge 2 ] || die "$(m "--version 뒤에 버전을 준다" "--version needs a version")"; VERSION=${2#v}; shift 2 ;;
      --version=*) VERSION=${1#--version=}; VERSION=${VERSION#v}; shift ;;
      --from-source) MODE=source; shift ;;
      --source-dir) [ $# -ge 2 ] || die "$(m "--source-dir 뒤에 폴더를 준다" "--source-dir needs a folder")"; SOURCE_DIR=$2; MODE=source; shift 2 ;;
      --uninstall) UNINSTALL=1; shift ;;
      -h|--help) usage; exit 0 ;;
      *) die "$(m "모르는 인자" "Unknown argument"): $1 (--help)" ;;
    esac
  done
  if [ "$UNINSTALL" = 1 ]; then
    [ "$MODE" = binary ] && [ -z "$VERSION" ] || die "$(m "--uninstall은 --version·--from-source·--source-dir과 같이 쓰지 않는다" "--uninstall can't be used with --version·--from-source·--source-dir")"
    MODE=uninstall
  fi

  [ -n "${HOME:-}" ] || die "$(m "HOME 환경 변수가 없다" "HOME is not set")"
  BIN_DIR=${PORCHR_BIN_DIR:-$HOME/.local/bin}
  case "$BIN_DIR" in /*) ;; *) BIN_DIR=$PWD/$BIN_DIR ;; esac
  while :; do case "$BIN_DIR" in */.) BIN_DIR=${BIN_DIR%/.} ;; */) BIN_DIR=${BIN_DIR%/} ;; *) break ;; esac; done
  if [ -n "${PORCHR_DATA_DIR:-}" ]; then DATA_DIR=$PORCHR_DATA_DIR
  elif [ -n "${XDG_DATA_HOME:-}" ]; then DATA_DIR=$XDG_DATA_HOME/porchr
  else DATA_DIR=$HOME/.local/share/porchr; fi
  PLUGINS_DIR=$DATA_DIR/plugins
  RECEIPT=$DATA_DIR/install.toml
  STATE_DIR=${PORCHR_STATE_DIR:-$HOME/.local/state/porchr}
  if [ -n "${XDG_CONFIG_HOME:-}" ]; then CONFIG_DIR=$XDG_CONFIG_HOME/porchr
  else CONFIG_DIR=$HOME/.config/porchr; fi

  if [ "$MODE" = uninstall ]; then
    uninstall
    exit 0
  fi

  TMP=$(mktemp -d "${TMPDIR:-/tmp}/porchr-install.XXXXXX")
  trap 'rm -rf "$TMP"' EXIT
  trap 'exit 130' INT TERM
  STAGE=$TMP/stage
  mkdir -p "$STAGE/bin" "$STAGE/plugins"

  LATEST=https://github.com/porchr/porchr/releases/latest/download
  if [ -n "${PORCHR_RELEASE_URL:-}" ]; then BASE=${PORCHR_RELEASE_URL%/}
  elif [ -n "$VERSION" ]; then BASE=https://github.com/porchr/porchr/releases/download/v$VERSION
  else BASE=$LATEST; fi

  if [ "$MODE" = binary ]; then fetch_binary; else build_source; fi
  install_staged
}

main "$@"
