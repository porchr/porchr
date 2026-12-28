#!/bin/bash
# 릴리스 자산을 만든다. release workflow와 설치 시험(tests/install_test.sh)이 같이 쓴다.
#
#   install/package.sh --out dist --target aarch64-apple-darwin --target x86_64-apple-darwin   # 빌드해서 묶기 (release workflow)
#   install/package.sh --out dist --prebuilt     # 이미 빌드한 target/release(이 컴퓨터의 target)를 묶기 (설치 시험)
#   install/package.sh --print-refs 0.1.0        # 릴리스 목록에서 porchr-ui·porchr-nvim·porchr-code 버전 (workflow가 받을 태그)
#   --expect-version V: 소스의 porchr 판이 V가 아니면 묶지 않는다 (workflow가 태그 판을 준다)
#   --out 폴더는 없거나 비어 있어야 한다 (남은 옛 묶음이 SHA256SUMS·formula에 섞이지 않게)
#
# 옆 저장소: PORCHR_UI_DIR (기본 ../porchr-ui), PORCHR_NVIM_DIR (기본 ../porchr-nvim), PORCHR_CODE_DIR (기본 ../porchr-code). 묶음 폴더처럼 나란히 둔다
# 릴리스 목록: PORCHR_RELEASE_LIST (기본 install/releases.toml, 설치 시험이 바꾼다)
# formula의 내려받기 주소: PORCHR_FORMULA_URL (기본 https://github.com/porchr/porchr/releases/download/v<porchr>)
#
# 만드는 것 (--out 폴더):
#   porchr-<v>-<target>.tar.gz      bin/porchr
#   porchr-ui-<v>-<target>.tar.gz   bin/porchr-ui
#   porchr-nvim-<v>.tar.gz          porchr-nvim 저장소의 파일 (git이 추적하는 것)
#   porchr-code-<v>.tar.gz          화면 묶음 porchr-code 저장소의 파일 (git이 추적하는 것)
#   install.sh                      설치 스크립트 (릴리스 자산 주소로 내려받는다)
#   release.toml                    이 릴리스의 버전 묶음·프로토콜·플러그인 API·시험한 에이전트 CLI·target (설치 스크립트가 읽는다)
#   porchr.rb                       tap(porchr/homebrew-tap)에 넣을 Homebrew formula 하나 (porchr·porchr-ui·porchr-nvim·porchr-code. macOS target 둘이 다 있을 때 완전하다)
#   SHA256SUMS
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
UI="${PORCHR_UI_DIR:-$ROOT/../porchr-ui}"
NVIM="${PORCHR_NVIM_DIR:-$ROOT/../porchr-nvim}"
CODE="${PORCHR_CODE_DIR:-$ROOT/../porchr-code}"
LIST="${PORCHR_RELEASE_LIST:-$ROOT/install/releases.toml}"
die() { echo "package.sh: $*" >&2; exit 1; }

OUT="" PREBUILT=0 REFS="" EXPECT="" TARGETS=()
while [ $# -gt 0 ]; do
  case "$1" in
    --out) OUT="$2"; shift 2 ;;
    --target) TARGETS+=("$2"); shift 2 ;;
    --prebuilt) PREBUILT=1; shift ;;
    --print-refs) REFS="${2#v}"; shift 2 ;;
    --expect-version) EXPECT="${2#v}"; shift 2 ;;
    -h|--help) sed -n '2,22p' "$0"; exit 0 ;;
    *) die "모르는 인자: $1" ;;
  esac
done

# 릴리스 목록에서 porchr 버전이 $1인 줄: "키 값" 줄들 (없으면 빈 글)
entry() {
  awk -v v="$1" '
    /^\[\[release\]\]/ { if (found) exit; blk = ""; next }
    /^[a-z_]+ *=/ {
      k = $1; val = $0; sub(/^[^=]*= */, "", val); sub(/ *#.*$/, "", val); gsub(/"/, "", val)
      blk = blk k " " val "\n"
      if (k == "porchr" && val == v) found = 1
    }
    END { if (found) printf "%s", blk }' "$LIST"
}
field() { awk -v k="$1" '$1 == k { print $2; exit }' <<<"$2"; }

if [ -n "$REFS" ]; then
  E="$(entry "$REFS")"
  [ -n "$E" ] || die "릴리스 목록($LIST)에 porchr $REFS 줄이 없다"
  echo "ui=$(field porchr_ui "$E")"
  echo "nvim=$(field porchr_nvim "$E")"
  echo "code=$(field porchr_code "$E")"
  exit 0
fi
[ -n "$OUT" ] || die "--out <폴더>가 필요하다 (--help)"
[ -f "$UI/Cargo.toml" ] || die "porchr-ui 저장소가 없다: $UI (PORCHR_UI_DIR)"
[ -f "$NVIM/porchr-plugin.toml" ] || die "porchr-nvim 저장소가 없다: $NVIM (PORCHR_NVIM_DIR)"
[ -f "$CODE/porchr-bundle.toml" ] || die "화면 묶음 porchr-code 저장소가 없다: $CODE (PORCHR_CODE_DIR)"

# 소스에서 읽은 버전 (릴리스 목록과 맞춰 본다)
PV="$(sed -n '/^\[workspace.package\]/,/^\[/s/^version *= *"\(.*\)"/\1/p' "$ROOT/Cargo.toml")"
UV="$(sed -n '/^\[package\]/,/^\[/s/^version *= *"\(.*\)"/\1/p' "$UI/Cargo.toml")"
NV="$(sed -n 's/^version *= *"\(.*\)".*/\1/p' "$NVIM/porchr-plugin.toml" | head -1)"
NAPI="$(sed -n 's/^api *= *\([0-9][0-9]*\).*/\1/p' "$NVIM/porchr-plugin.toml" | head -1)"
CV="$(sed -n 's/^version *= *"\(.*\)".*/\1/p' "$CODE/porchr-bundle.toml" | head -1)"
CAPI="$(sed -n 's/^api *= *\([0-9][0-9]*\).*/\1/p' "$CODE/porchr-bundle.toml" | head -1)"
UAPI="$(sed -n 's/^pub const PLUGIN_API: u32 = \([0-9][0-9]*\);.*/\1/p' "$UI/src/discover.rs")"
PROTO="$(sed -n 's/^pub const PROTOCOL_VERSION: u32 = \([0-9][0-9]*\);.*/\1/p' "$ROOT/crates/porchr-proto/src/lib.rs")"
for v in PV UV NV NAPI CV CAPI UAPI PROTO; do [ -n "${!v}" ] || die "소스에서 $v를 읽지 못했다"; done
[ "$NAPI" = "$UAPI" ] || die "porchr-nvim의 플러그인 API($NAPI)가 porchr-ui($UAPI)와 다르다"
[ "$CAPI" = "$UAPI" ] || die "porchr-code(porchr-bundle.toml)의 플러그인 API($CAPI)가 porchr-ui($UAPI)와 다르다"
# 묶음 안 플러그인도 하나씩 (porchr-ui는 판이 다른 플러그인을 읽지 않는다: 깔고 나서 트리 같은 것이 빠지지 않게)
for m in "$CODE"/*/porchr-plugin.toml; do
  [ -f "$m" ] || die "porchr-code에 플러그인이 없다: $CODE"
  a="$(sed -n 's/^api *= *\([0-9][0-9]*\).*/\1/p' "$m" | head -1)"
  [ "$a" = "$UAPI" ] || die "porchr-code의 $(basename "$(dirname "$m")") 플러그인 API(${a:-없음})가 porchr-ui($UAPI)와 다르다"
  # porchr-ui는 묶음 안 플러그인을 그 매니페스트의 판으로 부른다 (알림 "porchr-code.theme 0.1.0"): 묶음을 올리면 다 같이 올린다
  v="$(sed -n 's/^version *= *"\(.*\)".*/\1/p' "$m" | head -1)"
  [ "$v" = "$CV" ] || die "porchr-code의 $(basename "$(dirname "$m")") 플러그인 판(${v:-없음})이 묶음 판($CV)과 다르다 (porchr-bundle.toml을 올렸으면 묶음 안 매니페스트도)"
done
[ -z "$EXPECT" ] || [ "$EXPECT" = "$PV" ] || die "태그 판 $EXPECT 이 소스의 porchr 판 $PV 와 다르다 (Cargo.toml을 올렸나)"
if [ -e "$OUT" ] && [ -n "$(ls -A "$OUT")" ]; then die "--out 폴더가 비어 있지 않다: $OUT"; fi

CLAUDE_CODE="" GROK="" ANTIGRAVITY="" CODEX=""
E="$(entry "$PV")"
if [ -n "$E" ]; then
  for pair in "porchr_ui:$UV" "porchr_nvim:$NV" "porchr_code:$CV" "protocol:$PROTO" "plugin_api:$UAPI"; do
    k="${pair%%:*}" want="${pair#*:}"
    got="$(field "$k" "$E")"
    [ "$got" = "$want" ] || die "릴리스 목록의 porchr $PV 줄 $k = $got 인데 소스는 $want 다"
  done
  CLAUDE_CODE="$(field claude_code "$E")" GROK="$(field grok "$E")" ANTIGRAVITY="$(field antigravity "$E")" CODEX="$(field codex "$E")"
elif [[ "$PV" != *-* ]]; then
  die "릴리스 목록($LIST)에 porchr $PV 줄이 없다 (정식 판은 목록에 먼저 적는다)"
fi

# 바이너리: target마다 porchr, porchr-ui 경로 (macOS의 /bin/bash 3.2에는 연관 배열이 없어서 함수로)
HOST="$(rustc -vV | sed -n 's/^host: //p')"
# cargo가 쓰는 빌드 폴더 (CARGO_TARGET_DIR, cargo 설정의 build.target-dir까지 따른다)
target_dir() {
  local d
  d="$(cd "$1" && cargo metadata --format-version 1 --no-deps 2>/dev/null | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
  echo "${d:-$1/target}"
}
TD_CORE="$(target_dir "$ROOT")" TD_UI="$(target_dir "$UI")"
core_bin() { if [ "$PREBUILT" = 1 ]; then echo "$TD_CORE/release/porchr"; else echo "$TD_CORE/$1/release/porchr"; fi; }
ui_bin() { if [ "$PREBUILT" = 1 ]; then echo "$TD_UI/release/porchr-ui"; else echo "$TD_UI/$1/release/porchr-ui"; fi; }
if [ "$PREBUILT" = 1 ]; then
  [ ${#TARGETS[@]} -eq 0 ] || die "--prebuilt는 이 컴퓨터 target($HOST)만 묶는다 (--target과 같이 쓰지 않는다)"
  TARGETS=("$HOST")
else
  [ ${#TARGETS[@]} -gt 0 ] || TARGETS=("$HOST")
  for t in "${TARGETS[@]}"; do
    echo "빌드: $t"
    (cd "$ROOT" && cargo build --release --locked --target "$t" -p porchr)
    (cd "$UI" && cargo build --release --locked --target "$t")
  done
fi
arch_of() { case "$1" in aarch64-*) echo arm64 ;; x86_64-*) echo x86_64 ;; *) echo "" ;; esac; }
for t in "${TARGETS[@]}"; do
  for b in "$(core_bin "$t")" "$(ui_bin "$t")"; do
    [ -x "$b" ] || die "바이너리가 없다: $b"
    a="$(arch_of "$t")"
    if [ -n "$a" ] && command -v lipo >/dev/null; then
      lipo -archs "$b" | grep -qw "$a" || die "$b 가 $t($a) 바이너리가 아니다: $(lipo -archs "$b")"
    fi
  done
  # 이 컴퓨터에서 돌 수 있는 것은 판 번호까지 본다 (--prebuilt가 옛 빌드를 묶지 않게)
  if [ "$t" = "$HOST" ]; then
    [ "$("$(core_bin "$t")" --version)" = "porchr $PV" ] || die "$(core_bin "$t") 가 porchr $PV 가 아니다 (cargo build --release)"
    [ "$("$(ui_bin "$t")" --version)" = "porchr-ui $UV" ] || die "$(ui_bin "$t") 가 porchr-ui $UV 가 아니다 (porchr-ui에서 cargo build --release)"
  fi
done

mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/porchr-package.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
# macOS tar가 ._ 파일·확장 속성을 넣지 않게
export COPYFILE_DISABLE=1
pack() { # 폴더 이름 → $OUT/<이름>.tar.gz (만든 사람의 계정 이름이 묶음에 남지 않게)
  tar -C "$WORK" --uid 0 --gid 0 --uname root --gname wheel -czf "$OUT/$1.tar.gz" "$1"
}
# 저장소의 라이선스 파일을 묶음에: LICENSE, 있으면 THIRD-PARTY-NOTICES.md (porchr-ui: Neovim·Vim에서 옮긴 코드),
# THIRD-PARTY-LICENSES.md (의존 crate 라이선스 모음, cargo-about: 저장소의 about.toml 머리 주석대로 다시 만든다)
license() { for f in LICENSE THIRD-PARTY-NOTICES.md THIRD-PARTY-LICENSES.md; do [ -f "$1/$f" ] && cp "$1/$f" "$2/"; done; return 0; }
for t in "${TARGETS[@]}"; do
  d="porchr-$PV-$t"; mkdir -p "$WORK/$d/bin"; cp "$(core_bin "$t")" "$WORK/$d/bin/porchr"; license "$ROOT" "$WORK/$d"; pack "$d"
  d="porchr-ui-$UV-$t"; mkdir -p "$WORK/$d/bin"; cp "$(ui_bin "$t")" "$WORK/$d/bin/porchr-ui"; license "$UI" "$WORK/$d"; pack "$d"
done
# 플러그인 저장소 → $WORK/<이름> (git이 추적하는 파일만, git 밖이면 .git만 빼고)
copy_repo() {
  mkdir -p "$WORK/$2"
  if git -C "$1" rev-parse --git-dir >/dev/null 2>&1; then
    (cd "$1" && git ls-files -z | tar --null -T - -cf -) | (cd "$WORK/$2" && tar -xf -)
  else
    (cd "$1" && tar --exclude .git -cf - .) | (cd "$WORK/$2" && tar -xf -)
  fi
}
d="porchr-nvim-$NV"; copy_repo "$NVIM" "$d"
[ -f "$WORK/$d/porchr-plugin.toml" ] || die "porchr-nvim 묶음에 매니페스트가 없다"
pack "$d"
d="porchr-code-$CV"; copy_repo "$CODE" "$d"
[ -f "$WORK/$d/porchr-bundle.toml" ] || die "porchr-code 묶음에 묶음 매니페스트가 없다 (git이 추적하지 않나)"
pack "$d"
cp "$ROOT/install/install.sh" "$OUT/install.sh"
chmod 755 "$OUT/install.sh"

# release.toml은 릴리스 자산이고 release workflow가 릴리스 노트로도 쓴다: 영어로
targets_toml="$(printf '"%s", ' "${TARGETS[@]}")"
cat > "$OUT/release.toml" <<EOF
# Versions in this release (written by install/package.sh, read by install.sh)
porchr = "$PV"
porchr_ui = "$UV"
porchr_nvim = "$NV"
porchr_code = "$CV"
protocol = $PROTO
plugin_api = $UAPI
claude_code = "$CLAUDE_CODE"
grok = "$GROK"
antigravity = "$ANTIGRAVITY"
codex = "$CODEX"
targets = [${targets_toml%, }]
EOF

# Homebrew formula (tap에 넣는다). 없는 target은 비워 둔다 (release workflow는 둘 다 만든다)
sha() { shasum -a 256 "$1" | cut -d' ' -f1; }
URL="${PORCHR_FORMULA_URL:-https://github.com/porchr/porchr/releases/download/v$PV}"
sha_or_none() { [ -f "$OUT/$1" ] && sha "$OUT/$1" || echo "MISSING-$1"; }
render() { # 틀 → 파일
  sed -e "s|@URL@|$URL|g" \
      -e "s|@PORCHR_VERSION@|$PV|g" -e "s|@UI_VERSION@|$UV|g" -e "s|@NVIM_VERSION@|$NV|g" -e "s|@CODE_VERSION@|$CV|g" \
      -e "s|@PORCHR_ARM_SHA@|$(sha_or_none "porchr-$PV-aarch64-apple-darwin.tar.gz")|g" \
      -e "s|@PORCHR_INTEL_SHA@|$(sha_or_none "porchr-$PV-x86_64-apple-darwin.tar.gz")|g" \
      -e "s|@UI_ARM_SHA@|$(sha_or_none "porchr-ui-$UV-aarch64-apple-darwin.tar.gz")|g" \
      -e "s|@UI_INTEL_SHA@|$(sha_or_none "porchr-ui-$UV-x86_64-apple-darwin.tar.gz")|g" \
      -e "s|@NVIM_SHA@|$(sha_or_none "porchr-nvim-$NV.tar.gz")|g" \
      -e "s|@CODE_SHA@|$(sha_or_none "porchr-code-$CV.tar.gz")|g" \
      "$1" > "$2"
}
render "$ROOT/install/homebrew/porchr.rb.in" "$OUT/porchr.rb"
grep -q MISSING "$OUT/porchr.rb" && echo "주의: macOS target 둘이 다 있지 않아 formula가 완전하지 않다 (tap에 넣지 않는다)"

(cd "$OUT" && rm -f SHA256SUMS && for f in *; do [ -f "$f" ] && shasum -a 256 "$f"; done > "$WORK/sums" && mv "$WORK/sums" SHA256SUMS)
echo "묶었다: porchr $PV, porchr-ui $UV, porchr-nvim $NV, porchr-code $CV (프로토콜 $PROTO, 플러그인 API $UAPI), target ${TARGETS[*]} → $OUT"
