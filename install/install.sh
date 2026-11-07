#!/bin/sh
# porchr 설치 스크립트 (ADR-0011·0029). porchr(코어·CLI), porchr-ui, 기본 플러그인 porchr-nvim을 서로 맞는 버전으로 깐다.
#
#   curl -fsSL https://github.com/porchr/porchr/releases/latest/download/install.sh | sh
#   curl -fsSL https://github.com/porchr/porchr/releases/latest/download/install.sh | sh -s -- --version 0.1.0
#   sh install.sh --from-source                  # cargo로 빌드해서 깐다 (Linux는 이것만, 바이너리가 없다)
#   sh install.sh --from-source --source-dir DIR # DIR 안에 나란히 둔 porchr·porchr-ui·porchr-nvim을 빌드 (받지 않는다)
#   sh install.sh --uninstall                    # 깐 것만 지운다 (기록·설정은 남긴다)
#
# 깔리는 곳: ~/.local/bin/porchr, ~/.local/bin/porchr-ui, ~/.local/share/porchr/plugins/porchr-nvim/ (porchr-ui가 찾는 곳),
#   깐 것의 목록 ~/.local/share/porchr/install.toml (--uninstall은 여기 적힌 것만 지운다)
# 업그레이드는 다시 돌리면 된다. 돌고 있는 코어는 건드리지 않는다 (끄면 도는 턴이 끊긴다). 새 코어는 사용자가 porchr stop 한 뒤부터
# 건드리지 않는 것: 셸 설정 파일, ~/.config, 기록 (PHILOSOPHY.md 9번), 링크, 이 스크립트가 깔지 않은 플러그인 폴더와 .git이 있는 폴더.
# claude(Claude Code)는 깔지 않는다 (7번)
#
# 환경 변수: PORCHR_RELEASE_URL (릴리스 자산이 있는 주소, file:// 도 된다), PORCHR_BIN_DIR (기본 ~/.local/bin),
#   PORCHR_DATA_DIR·XDG_DATA_HOME (porchr-ui와 같다), PORCHR_GIT_URL (--from-source가 받는 곳, 기본 https://github.com/porchr)
#
# 본문은 맨 끝의 main 한 줄이 부른다: curl … | sh 가 받다가 끊겨도 반쯤 돌지 않는다
set -eu

say() { printf '%s\n' "$*"; }
die() { printf 'porchr 설치: %s\n' "$*" >&2; exit 1; }
has() { command -v "$1" >/dev/null 2>&1; }

# curl … | sh 로 돌면 $0이 파일이 아니라서 글을 여기에 둔다
usage() {
  cat <<'EOF'
porchr 설치 스크립트: porchr, porchr-ui, porchr-nvim을 서로 맞는 버전으로 깐다

  sh install.sh                      최신 릴리스 (macOS arm64·x86_64)
  sh install.sh --version 0.1.0      그 릴리스
  sh install.sh --from-source        cargo로 빌드 (Linux는 이것만). --source-dir DIR: DIR의 porchr·porchr-ui·porchr-nvim으로
  sh install.sh --uninstall          깐 것만 지운다 (기록·설정은 남긴다)

깔리는 곳: ~/.local/bin/{porchr,porchr-ui}, ~/.local/share/porchr/plugins/porchr-nvim/
다시 돌리면 업그레이드다. 돌고 있는 코어는 건드리지 않는다 (도는 턴이 없을 때 porchr stop).
셸 설정 파일, ~/.config, 기록은 건드리지 않고 claude(Claude Code)는 깔지 않는다.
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
  : "${CORE_VERSION:=모름}" "${CORE_IN_TURN:=?}" "${CORE_SESSIONS:=?}"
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
    say "깐 것 목록이 없다 ($(show "$RECEIPT")). 이 스크립트가 깐 것인지 알 수 없어서 아무것도 지우지 않는다. 지우려면 손으로:"
    for f in "$BIN_DIR/porchr" "$BIN_DIR/porchr-ui" "$PLUGINS_DIR/porchr-nvim"; do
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
    die "코어가 돌고 있다 (버전 $CORE_VERSION, 세션 ${CORE_SESSIONS}개, 도는 턴 ${CORE_IN_TURN}개). 도는 턴이 없을 때 porchr stop 한 뒤 다시 돌린다"
  fi
  printf '%s\n' "$LIST" | while IFS= read -r f; do
    [ -n "$f" ] || continue
    if [ -L "$f" ]; then say "  건너뜀 $(show "$f"): 링크라 건드리지 않는다"; continue; fi
    [ -e "$f" ] || continue
    case "$f" in
      */porchr|*/porchr-ui)
        if [ ! -f "$f" ]; then say "  건너뜀 $(show "$f"): 파일이 아니다"; continue; fi
        rm -f "$f" ;;
      */porchr-nvim)
        if [ ! -d "$f" ] || [ -e "$f/.git" ]; then say "  건너뜀 $(show "$f"): 고치는 중인 폴더(.git)이거나 폴더가 아니다"; continue; fi
        rm -rf "$f" ;;
      *) say "  건너뜀 $(show "$f"): 이 스크립트가 까는 이름이 아니다"; continue ;;
    esac
    say "  지웠다 $(show "$f")"
  done
  rm -f "$RECEIPT"
  rmdir "$PLUGINS_DIR" "$DATA_DIR" 2>/dev/null || true
  if [ -n "${PORCHR_CONFIG:-}" ]; then
    say "porchr를 지웠다. 기록($(show "$STATE_DIR"))과 설정 파일($(show "$PORCHR_CONFIG"), 옆의 init.lua·themes/도)은 남겼다. 기록까지 지우려면:"
    say "  rm -rf $(shq "$STATE_DIR")"
  else
    say "porchr를 지웠다. 기록($(show "$STATE_DIR"))과 설정($(show "$CONFIG_DIR"))은 남겼다. 그것까지 지우려면:"
    say "  rm -rf $(shq "$STATE_DIR") $(shq "$CONFIG_DIR")"
  fi
}

# ---------------------------------------------------------------- 받기 (바이너리)
fetch() { curl -fsSL --retry 3 --proto '=https,file' -o "$2" "$1" || die "받지 못했다: $1"; }
sha256() { if has shasum; then shasum -a 256 "$1" | cut -d' ' -f1; else sha256sum "$1" | cut -d' ' -f1; fi; }
verify() { # 파일 이름 (SHA256SUMS에 있는 것)
  want=$(awk -v f="$1" '$2 == f || $2 == "*" f { print $1; exit }' "$TMP/SHA256SUMS")
  [ -n "$want" ] || die "SHA256SUMS에 $1 이 없다"
  [ "$(sha256 "$TMP/$1")" = "$want" ] || die "$1 의 체크섬이 맞지 않는다 (받은 파일이 깨졌다. 다시 돌린다)"
}

read_release() {
  has curl || die "curl이 없다"
  fetch "$BASE/release.toml" "$TMP/release.toml"
  PV=$(toml_get "$TMP/release.toml" porchr)
  UV=$(toml_get "$TMP/release.toml" porchr_ui)
  NV=$(toml_get "$TMP/release.toml" porchr_nvim)
  CLAUDE_CODE=$(toml_get "$TMP/release.toml" claude_code)
  [ -n "$PV" ] && [ -n "$UV" ] && [ -n "$NV" ] || die "릴리스 목록(release.toml)을 읽지 못했다: $BASE"
  [ -z "$VERSION" ] || [ "$VERSION" = "$PV" ] || die "$BASE 는 porchr $PV 릴리스다 (--version $VERSION)"
  # latest로 판을 알았으면 나머지는 그 판 주소로 받는다 (받는 사이에 새 릴리스가 나와도 섞이지 않게)
  if [ "$BASE" = "$LATEST" ]; then BASE=https://github.com/porchr/porchr/releases/download/v$PV; fi
}

fetch_binary() {
  case "$(uname -s)" in
    Darwin) ;;
    *) die "$(uname -s) 바이너리는 없다 (0.1.0은 macOS만 확인한다). cargo가 있으면 --from-source로 빌드해서 깐다" ;;
  esac
  ARCH=$(uname -m)
  # Rosetta로 돈 셸이어도 이 Mac이 Apple 칩이면 arm64를 깐다
  if [ "$ARCH" = x86_64 ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ]; then ARCH=arm64; fi
  case "$ARCH" in
    arm64|aarch64) TARGET=aarch64-apple-darwin ;;
    x86_64) TARGET=x86_64-apple-darwin ;;
    *) die "이 칩($ARCH)의 바이너리는 없다" ;;
  esac
  read_release
  grep -q "\"$TARGET\"" "$TMP/release.toml" || die "porchr $PV 릴리스에 $TARGET 바이너리가 없다"
  say "porchr $PV 를 받는다 ($TARGET, $BASE)"
  fetch "$BASE/SHA256SUMS" "$TMP/SHA256SUMS"
  for f in "porchr-$PV-$TARGET.tar.gz" "porchr-ui-$UV-$TARGET.tar.gz" "porchr-nvim-$NV.tar.gz"; do
    fetch "$BASE/$f" "$TMP/$f"
    verify "$f"
    tar -xzf "$TMP/$f" -C "$TMP"
  done
  cp "$TMP/porchr-$PV-$TARGET/bin/porchr" "$STAGE/bin/porchr"
  cp "$TMP/porchr-ui-$UV-$TARGET/bin/porchr-ui" "$STAGE/bin/porchr-ui"
  cp -R "$TMP/porchr-nvim-$NV" "$STAGE/plugins/porchr-nvim"
  FROM=$BASE
}

# ---------------------------------------------------------------- 빌드 (소스)
# cargo가 쓰는 빌드 폴더 (CARGO_TARGET_DIR, cargo 설정의 build.target-dir까지 따른다)
target_dir() {
  d=$( (cd "$1" && cargo metadata --format-version 1 --no-deps 2>/dev/null) | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
  printf '%s' "${d:-$1/target}"
}

build_source() {
  has cargo || die "cargo가 없다 (https://rustup.rs)"
  if [ -n "$SOURCE_DIR" ]; then
    SRC=$(cd "$SOURCE_DIR" && pwd) || die "폴더가 없다: $SOURCE_DIR"
  else
    has git || die "git이 없다"
    read_release
    SRC=$TMP/src
    GIT=${PORCHR_GIT_URL:-https://github.com/porchr}
    for pair in "porchr:$PV" "porchr-ui:$UV" "porchr-nvim:$NV"; do
      repo=${pair%%:*} ver=${pair#*:}
      say "받는다: $repo v$ver ($GIT/$repo)"
      git clone -q --depth 1 --branch "v$ver" "$GIT/$repo.git" "$SRC/$repo" 2>/dev/null \
        || git clone -q --depth 1 --branch "v$ver" "$GIT/$repo" "$SRC/$repo" || die "받지 못했다: $GIT/$repo v$ver"
    done
  fi
  for f in porchr/Cargo.toml porchr-ui/Cargo.toml porchr-nvim/porchr-plugin.toml; do
    [ -f "$SRC/$f" ] || die "$SRC 에 $f 가 없다 (porchr·porchr-ui·porchr-nvim을 나란히 둔다)"
  done
  say "빌드한다: $(show "$SRC") (cargo build --release, 몇 분 걸린다)"
  (cd "$SRC/porchr" && cargo build --release --locked -p porchr) || die "porchr를 빌드하지 못했다"
  (cd "$SRC/porchr-ui" && cargo build --release --locked) || die "porchr-ui를 빌드하지 못했다"
  for pair in "porchr:$SRC/porchr" "porchr-ui:$SRC/porchr-ui"; do
    name=${pair%%:*} b=$(target_dir "${pair#*:}")/release/${pair%%:*}
    [ -x "$b" ] || die "빌드한 $name 이 $b 에 없다 (cargo 설정의 build.target을 쓰면 그것을 빼고 다시)"
    cp "$b" "$STAGE/bin/$name"
  done
  mkdir -p "$STAGE/plugins/porchr-nvim"
  (cd "$SRC/porchr-nvim" && tar --exclude .git -cf - .) | (cd "$STAGE/plugins/porchr-nvim" && tar -xf -)
  PV=$("$STAGE/bin/porchr" --version | sed 's/^porchr //')
  UV=$("$STAGE/bin/porchr-ui" --version | sed 's/^porchr-ui //')
  NV=$(toml_get "$STAGE/plugins/porchr-nvim/porchr-plugin.toml" version)
  CLAUDE_CODE=""
  FROM=source:$SRC
}

# ---------------------------------------------------------------- 깔기
# 바꾸기 전에 다 본다: 바이너리 자리에 파일이 아닌 것(폴더 등)이 있으면 아무것도 바꾸지 않고 멈춘다
preflight() {
  for f in "$BIN_DIR/porchr" "$BIN_DIR/porchr-ui"; do
    if [ ! -L "$f" ] && [ -e "$f" ] && [ ! -f "$f" ]; then
      die "$(show "$f") 가 파일이 아니다 (폴더 등). 거기에는 깔 수 없어서 아무것도 바꾸지 않았다. 그것을 옮기거나 PORCHR_BIN_DIR을 바꾼다"
    fi
  done
}

# 새 것을 옆에 쓰고 이름을 바꾼다: 도는 프로세스는 옛 파일을 계속 쓰고, 덮어쓴 바이너리의 서명 문제도 없다
put_bin() { # 원본 대상
  if [ -L "$2" ]; then say "  건너뜀 $(show "$2"): 링크라 건드리지 않는다 (→ $(readlink "$2"))"; return 0; fi
  tmp=$(dirname "$2")/.$(basename "$2").new.$$
  rm -f "$tmp"
  cp "$1" "$tmp" && chmod 755 "$tmp" || die "$(show "$tmp") 에 쓰지 못했다"
  mv -f "$tmp" "$2" || { rm -f "$tmp"; die "$(show "$2") 를 바꾸지 못했다"; }
  INSTALLED="$INSTALLED
  \"$2\","
}

put_plugin() { # 원본 대상
  if [ -L "$2" ]; then say "  건너뜀 $(show "$2"): 링크라 건드리지 않는다 (→ $(readlink "$2"))"; return 0; fi
  if [ -e "$2" ] && ! plugin_ours "$2"; then
    if [ -f "$RECEIPT" ] && receipt_files "$RECEIPT" | grep -qxF "$2"; then why="고치는 중인 폴더(.git)라 건드리지 않는다"; else why="이 스크립트가 깐 것이 아니다"; fi
    say "  건너뜀 $(show "$2"): $why. 새 판을 쓰려면 그 폴더를 옮기고 다시 돌린다"
    return 0
  fi
  tmp=$(dirname "$2")/.$(basename "$2").new.$$
  old=$(dirname "$2")/.$(basename "$2").old.$$
  rm -rf "$tmp" "$old"
  cp -R "$1" "$tmp" || die "$(show "$tmp") 에 쓰지 못했다"
  if [ -e "$2" ]; then mv "$2" "$old" || { rm -rf "$tmp"; die "$(show "$2") 를 바꾸지 못했다"; }; fi
  if ! mv "$tmp" "$2"; then
    [ ! -e "$old" ] || mv "$old" "$2"
    rm -rf "$tmp"
    die "$(show "$2") 를 바꾸지 못했다 (옛것으로 되돌렸다)"
  fi
  rm -rf "$old"
  INSTALLED="$INSTALLED
  \"$2\","
}

install_staged() {
  "$STAGE/bin/porchr" --version >/dev/null 2>&1 || die "받은 porchr가 이 컴퓨터에서 돌지 않는다"
  preflight
  # 새 바이너리로 묻는다: 새 바이너리도 도는 옛 코어와 말이 통한다 (core.hello)
  core_status "$STAGE/bin/porchr"
  mkdir -p "$BIN_DIR" "$PLUGINS_DIR"
  INSTALLED=""
  put_bin "$STAGE/bin/porchr" "$BIN_DIR/porchr"
  put_bin "$STAGE/bin/porchr-ui" "$BIN_DIR/porchr-ui"
  put_plugin "$STAGE/plugins/porchr-nvim" "$PLUGINS_DIR/porchr-nvim"

  cat > "$RECEIPT.new.$$" <<EOF
# porchr 설치 스크립트가 깐 것 (install.sh --uninstall이 읽는다)
porchr = "$PV"
porchr_ui = "$UV"
porchr_nvim = "$NV"
from = "$FROM"
installed_at = "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
files = [$INSTALLED
]
EOF
  mv -f "$RECEIPT.new.$$" "$RECEIPT"

  say "깔았다: porchr $PV, porchr-ui $UV, porchr-nvim $NV"
  say "  $(show "$BIN_DIR")/porchr, $(show "$BIN_DIR")/porchr-ui, $(show "$PLUGINS_DIR")/porchr-nvim/"
  [ -z "$CLAUDE_CODE" ] || say "  시험한 Claude Code: $CLAUDE_CODE"

  if [ "$CORE_RUNNING" = 1 ]; then
    if [ "$CORE_VERSION" != "$PV" ] || [ "$MODE" = source ]; then
      say "도는 코어(버전 $CORE_VERSION, 도는 턴 ${CORE_IN_TURN}개)는 그대로 둔다. 도는 턴이 없을 때 porchr stop 하면 다음 porchr ui가 새 코어를 띄운다"
    fi
  fi
  case ":${PATH:-}:" in
    *":$BIN_DIR:"*) ;;
    *)
      say "$(show "$BIN_DIR") 가 PATH에 없다. 셸 설정 파일(zsh면 ~/.zshrc)에 이 줄을 더한다 (이 스크립트는 고치지 않는다):"
      case "$BIN_DIR" in
        "$HOME"/*) say "  export PATH=\"\$HOME${BIN_DIR#"$HOME"}:\$PATH\"" ;;
        *) say "  export PATH=\"$BIN_DIR:\$PATH\"" ;;
      esac
      ;;
  esac
  found=$(command -v porchr 2>/dev/null || true)
  if [ -n "$found" ] && [ "$found" != "$BIN_DIR/porchr" ]; then
    say "주의: PATH에서 먼저 찾히는 porchr는 $(show "$found") 다 (이번에 깐 것은 $(show "$BIN_DIR")/porchr)"
  fi
  if ! has claude; then
    say "claude(Claude Code)가 없다. porchr는 깔린 Claude Code를 쓴다: https://claude.com/claude-code 에서 깔고 로그인한다"
  fi
  say "시작: porchr ui  (처음 켜면 새 세션의 권한 모드를 묻는다)"
}

main() {
  MODE=binary VERSION="" SOURCE_DIR="" UNINSTALL=0
  while [ $# -gt 0 ]; do
    case "$1" in
      --version) [ $# -ge 2 ] || die "--version 뒤에 버전을 준다"; VERSION=${2#v}; shift 2 ;;
      --version=*) VERSION=${1#--version=}; VERSION=${VERSION#v}; shift ;;
      --from-source) MODE=source; shift ;;
      --source-dir) [ $# -ge 2 ] || die "--source-dir 뒤에 폴더를 준다"; SOURCE_DIR=$2; MODE=source; shift 2 ;;
      --uninstall) UNINSTALL=1; shift ;;
      -h|--help) usage; exit 0 ;;
      *) die "모르는 인자: $1 (--help)" ;;
    esac
  done
  if [ "$UNINSTALL" = 1 ]; then
    [ "$MODE" = binary ] && [ -z "$VERSION" ] || die "--uninstall은 --version·--from-source·--source-dir과 같이 쓰지 않는다"
    MODE=uninstall
  fi

  [ -n "${HOME:-}" ] || die "HOME 환경 변수가 없다"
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
