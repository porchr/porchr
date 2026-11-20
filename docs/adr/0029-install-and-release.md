# 0029. 설치와 배포: 미리 빌드한 바이너리, 설치 스크립트와 자체 Homebrew tap, 릴리스 목록, 도는 코어는 건드리지 않는다

- 상태: **확정** (2026-11-06 사용자 결정 "추천대로"). ADR-0011의 "설치"·"버전 맞추기"를 자세히 정한다

## 맥락
- E9: 새 Mac에서 설치 스크립트 한 줄(또는 Homebrew)로 코어·UI·porchr-nvim이 깔리고 바로 돈다
- ADR-0011: 사용자는 `porchr` 하나를 설치하고, 설치 스크립트와 Homebrew가 셋을 묶는다. 설치 스크립트는 서로 맞는 버전 묶음(릴리스 목록)만 설치한다
- 저장소는 0.1.0까지 private이다. 공개 주소에서 내려받기는 public 뒤에야 된다
- porchr-ui는 코어 crate를 경로(`path = "../porchr/crates/…"`)로 가져온다 [조사]. 혼자 받아서는 빌드가 안 된다
- 0.1.0은 macOS만 확인한다 (Linux는 빌드만)

## 결정
1. **바이너리:** 태그를 달면 GitHub Actions가 빌드해 GitHub Releases에 올린다. macOS arm64·x86_64 (x86_64는 교차 빌드, 이 Mac에서는 Rosetta로 띄워 보기만). **Linux 바이너리는 올리지 않는다** (`--from-source`만)
2. **설치 스크립트** (`porchr/install/install.sh`): 릴리스 목록을 읽고 서로 맞는 바이너리와 기본 플러그인을 깐다: `~/.local/bin/porchr`, `~/.local/bin/porchr-ui`, `~/.local/share/porchr/plugins/porchr-nvim/`
   - `--from-source`: cargo로 빌드한다 (두 저장소를 나란히 받는다)
   - `claude`가 없으면 알리기만 하고 깔지 않는다 (PHILOSOPHY.md 7번)
   - 셸 rc와 `~/.config`는 건드리지 않는다. `~/.local/bin`이 PATH에 없으면 더할 줄을 보여 준다 (9번)
   - **주소:** 릴리스 자산 `curl -fsSL https://github.com/porchr/porchr/releases/latest/download/install.sh | sh`. 도메인은 0.1.0 뒤
   - **업그레이드:** 설치 스크립트를 다시 돌린다. **돌고 있는 코어는 건드리지 않는다** (끄면 도는 턴이 끊긴다). 새로 깐 바이너리와 도는 코어의 버전이 다르면 porchr-ui 에이전트 줄과 `porchr status`가 알린다. 사용자가 도는 턴이 없을 때 `porchr stop` 하면 다음 `porchr ui`가 새 코어를 띄운다
   - **지우기:** `--uninstall`은 깐 것(바이너리, 기본 플러그인)만 지운다. 기록(`~/.local/state/porchr`)과 설정(`~/.config/porchr`)은 남기고, 그것까지 지우는 명령을 보여 준다
3. **Homebrew:** 자체 tap `porchr/homebrew-tap` (`brew install porchr/tap/porchr`). `porchr` formula가 `porchr-ui` formula(porchr-nvim을 같이 깐다)에 기댄다. formula는 1번의 바이너리를 받는다. 업그레이드·지우기는 2번과 같다 (`brew upgrade`는 도는 코어를 건드리지 않는다). homebrew-core는 0.1.0 뒤. porchr-ui는 플러그인을 `<실행 파일>/../share/porchr/plugins`에서도 찾는다
4. **릴리스 목록** (`porchr/install/releases.toml`): 릴리스마다 porchr·porchr-ui·porchr-nvim 버전, 프로토콜 버전, 플러그인 API 버전. 셋 다 0.1.0에서 시작하고 그 뒤로는 따로 올린다
5. **CI:** private 동안은 태그 때 릴리스 빌드만 Actions로 한다. 시험은 저장소마다 로컬 스크립트 그대로. PR 시험 CI는 public 뒤
6. **porchr-ui의 코어 crate 의존:** 공개 전에 경로에서 git 태그로 바꾼다. 개발할 때는 `.cargo/config.toml`의 `[patch]`로 옆 폴더를 쓴다 (ADR-0011)
7. **crates.io:** 0.1.0에는 올리지 않는다 (ADR-0011: proto·client는 다른 UI가 생길 때)
8. **Claude Code 버전:** README와 릴리스 노트에 "시험한 Claude Code 버전"을 적는다. 실행 중 버전 검사·경고는 하지 않는다. stream-json이 바뀌어 깨지면 녹화를 새로 하고 고친 판을 낸다
9. **확인:** 빈 HOME으로 설치 스크립트를 돌리는 시험(자동), 이 Mac의 새 macOS 사용자 계정에서 설치 스크립트와 claude 로그인(사용자, 끝 점검. brew는 지금 계정에서 지우고 다시 깐다), 공개 주소로 한 번 더(0.1.0 날)

## 근거
- 미리 빌드한 바이너리는 Rust 도구 없이 깔리고 빠르다. 설치 스크립트와 brew가 같은 산출물을 받으니 확인할 것이 하나다
- 자체 tap은 바로 낼 수 있다. homebrew-core는 알려진 정도의 기준이 있다
- 릴리스 자산 주소는 그 릴리스와 같이 바뀌어, main의 스크립트가 릴리스보다 앞서는 일이 없다
- 도는 코어를 끄면 UI를 꺼도 에이전트가 돈다는 약속(PHILOSOPHY.md 10번 1)이 업그레이드 때 깨진다
- Claude Code는 며칠마다 바뀐다 (이번 주에 2.1.316 → 2.1.318). 버전마다 경고하면 늘 경고가 뜬다

## 버린 대안
- **소스만 (cargo 빌드):** 처음 쓰는 사람에게 Rust 도구가 필요하다
- **Linux 바이너리를 "확인 안 함"으로 올리기:** 확인하지 않은 판의 고장 신고를 받을 준비가 없다
- **설치 스크립트 주소를 main 파일로:** 릴리스보다 앞선 스크립트가 옛 릴리스를 깔 수 있다
- **업그레이드 때 코어를 다시 띄우기:** 도는 턴이 끊긴다
- **스스로 업데이트(`porchr update`):** 0.1.0 뒤

## 결과
- `porchr` 저장소에 `install/`(스크립트, 릴리스 목록)과 릴리스 workflow, 조직에 `homebrew-tap` 저장소가 생긴다
- 끝 기준 E9의 `brew install porchr`는 `brew install porchr/tap/porchr`로 읽는다
- `porchr status`와 porchr-ui 에이전트 줄이 코어·바이너리 버전 차이를 보인다
- **확인할 것:** 서명·공증하지 않은 바이너리를 curl·brew로 받으면 Gatekeeper에 걸리지 않는다 [추정]. 7-2에서 새 계정으로 확인하고, 걸리면 그때 정한다 (Apple Developer 등록은 1년 $99)

## 다시 볼 때
- Linux를 확인할 수 있게 되면
- homebrew-core 기준을 넘으면
- Gatekeeper에 걸리면

## 추가 (2026-11-07): 구현 (로드맵 7-2)
- **릴리스 자산** (porchr 저장소의 릴리스 하나에 다 둔다, `install/package.sh`가 만든다): `porchr-<v>-<target>.tar.gz`(bin/porchr), `porchr-ui-<v>-<target>.tar.gz`(bin/porchr-ui), `porchr-nvim-<v>.tar.gz`(git이 추적하는 파일), `install.sh`, `release.toml`(이 릴리스의 세 판·프로토콜·플러그인 API·시험한 Claude Code·target), `porchr.rb`·`porchr-ui.rb`(tap에 넣을 formula. 2026-11-09부터 `porchr.rb` 하나: 아래 "추가 (2026-11-09)"), `SHA256SUMS`. 묶음 안 파일 주인은 root·wheel (만든 사람의 계정 이름이 남지 않게)
- **릴리스 목록** `install/releases.toml`: `[[release]]`마다 `porchr`·`porchr_ui`·`porchr_nvim`·`protocol`·`plugin_api`·`claude_code`, 위가 최신. 첫 줄은 0.1.0 때 더한다. `package.sh`가 소스(workspace 판, porchr-ui 판, 매니페스트 판·api, `PROTOCOL_VERSION`, `PLUGIN_API`)와 맞춰 보고 맞지 않으면 묶지 않는다. 판에 `-`가 든 개발 판은 목록에 없어도 묶는다 (설치 시험용)
- **설치 스크립트:** 깐 것 목록 `~/.local/share/porchr/install.toml` (`--uninstall`은 거기 적힌 것만, 그것도 `porchr`·`porchr-ui`·`porchr-nvim` 이름일 때만 지운다. **목록이 없으면 아무것도 지우지 않는다**). 링크로 둔 것은 깔기·지우기 모두 건너뛴다 (개발 빌드를 이어 둔 사람). **바이너리 자리에 파일이 아닌 것이 있으면 아무것도 바꾸지 않고 멈추고, 플러그인 폴더는 깐 것 목록에 있고 `.git`이 없을 때만 바꾸고 지운다** (합치기 전 검토 R1·R2). 본문은 끝 줄의 `main`이 불러서 받다가 끊겨도 반쯤 돌지 않는다. 새 파일을 옆에 쓰고 이름을 바꾼다 (도는 프로세스는 옛 파일, 덮어쓴 바이너리의 서명 문제 없음). 도는 코어는 새 바이너리(지우기는 깐 것 목록의 porchr)의 `porchr status --json`으로 묻는다. **코어가 돌고 있으면 `--uninstall`은 멈춘다** (지운 바이너리로는 `porchr stop`을 할 수 없어서). Rosetta로 돈 셸이어도 Apple 칩이면 arm64. 바꾸는 곳: `PORCHR_RELEASE_URL`(file:// 도), `PORCHR_BIN_DIR`, `PORCHR_DATA_DIR`·`XDG_DATA_HOME`, `PORCHR_GIT_URL`. `--source-dir`는 나란히 둔 세 저장소를 받지 않고 빌드한다
- **`porchr status --json`:** `{porchr, core: {running, version?, protocol?, agents?, error?}, sessions?, inTurn?, socket, state}`. 소켓에 붙기만 하면 `running`이다 (말이 통하지 않으면 까닭은 `error`). 글 모양은 다국어화로 바뀌어서 설치 스크립트는 이것만 읽는다. 이름은 더하기만 한다
- **판 차이 알림:** `porchr status`는 자기 판과, porchr-ui는 깐 porchr(`porchr_bin()`: 실행 파일 옆, 없으면 PATH)의 `--version`과 `core.hello`의 `core_version`을 견준다. porchr-ui는 켤 때·다시 붙을 때 알림 한 번 + 에이전트 줄(idle에도) `깐 porchr X · 도는 코어 Y · 도는 턴이 없을 때 porchr stop`, 플러그인 state `core_gap`. 개발 판끼리(같은 `0.1.0-dev.0`)는 다시 빌드해도 보이지 않는다
- **Homebrew 플러그인 자리:** porchr-ui는 데이터 폴더 다음에 실행 파일 옆 `../share/porchr/plugins`를 본다 (부른 경로와 링크를 푼 경로 둘 다). 이름이 같으면 읽을 수 있는 앞의 것 (데이터 폴더의 것이 옛 API면 알리고 다음 자리의 것, 검토 U1). 깐 porchr의 `--version`은 2초까지만 기다린다 (U2)
- **판을 따로 올리기 (검토 R6):** porchr-ui가 코어 crate를 경로로 가져오는 동안(6번 전)은 porchr 판을 올리면 porchr-ui의 lock 파일도 바뀌어 `--locked` 빌드가 멈춘다 → 그동안은 porchr-ui도 lock만 고친 새 판으로 같이 태그한다. 6번을 하면 풀린다
- **workflow:** 태그 `v*`에 macos-14 하나에서 두 target (x86_64는 교차 빌드), 옆 저장소는 목록의 그 줄 태그, 태그 판과 소스 판이 다르면 멈춘다(`--expect-version`), private인 동안은 secret `PORCHR_CHECKOUT_TOKEN`. **릴리스는 초안으로** 만들고 사람이 릴리스 노트를 적어 낸다
- **확인한 것 [조사]:** ① x86_64 교차 빌드(rustup, Homebrew rust에는 x86_64 표준 라이브러리가 없다)가 Rosetta에서 가짜 claude 턴을 끝까지 돈다 ② arm64 바이너리는 링커가 ad-hoc 서명, x86_64는 서명 없음 ③ curl(https)·brew로 받은 파일에는 `com.apple.quarantine`이 붙지 않아 서명·공증 없이 돈다 (`spctl`은 검사했다면 거부한다고 답한다. 새 계정 확인은 끝 점검 F9) ④ Rust `current_exe`는 macOS에서 링크를 풀지 않은 경로를 준다 → brew로 띄운 코어는 `/opt/homebrew/bin/porchr daemon`이고, `brew upgrade`가 옛 판 폴더를 지워도 코어가 띄우는 `porchr mcp`가 깨지지 않는다 ⑤ 임시 로컬 tap에 file:// formula로 `brew install`·`brew test`가 지나고, 데이터 폴더가 비어 있어도 brew가 깐 porchr-nvim이 켜진다 (확인 뒤 지우고 tap·믿음 목록·캐시를 되돌렸다)
- **Homebrew 6의 tap 믿음(Tap Trust) [조사]:** 다른 사람의 tap은 이름을 대고 깐 formula 하나만 믿는다. 같은 tap 안에서 기대는 formula는 믿지 않아 `brew install porchr/tap/porchr`는 `porchr-ui`를 거부하고 멈춘다. 지금은 결정 3번 모양 그대로 두고 `brew install porchr/tap/porchr-ui porchr/tap/porchr`로 적었다. **formula를 하나로 합쳐 한 줄로 할지는 점검 때 묻는다**
- **기본값 tmux (E10, 로드맵 F8):** 설정 없는 tmux 3.5a에서 한글, Esc(escape-time 10), Alt+Enter·Ctrl+J 줄바꿈, 벨 알림, 창 크기는 된다. Shift+Enter는 Enter로 와서 글이 보내지고(extended-keys off), osc9·osc777 알림과 SSH의 OSC 52는 `allow-passthrough on`이 있어야 한다 → porchr-ui README "tmux에서"에 권하는 줄. `ui_tmux.sh` 끝 장면이 이 기본값을 굳혀 둔다

## 추가 (2026-11-09): Homebrew formula 하나 (점검 A 결정, 로드맵 7c)
- **결정 3번을 바꾼다:** "`porchr` formula가 `porchr-ui` formula(porchr-nvim을 같이 깐다)에 기댄다" → **`porchr` formula 하나가 porchr·porchr-ui·porchr-nvim을 같이 깐다.** 설치 줄은 `brew install porchr/tap/porchr` 한 줄. 사용자 결정 "합친다 (Recommended)" (2026-11-09 점검 A). 까닭은 위 "Homebrew 6의 tap 믿음": 같은 tap의 formula에 기대면 이름을 대지 않은 쪽을 믿지 않아 멈춘다. porchr-ui만 따로 깔 사람이 생기면 그때 나눈다
- **모양** (`porchr/install/homebrew/porchr.rb.in`, `porchr-ui.rb.in`은 지웠다): 본 내려받기는 그 target의 porchr 묶음, porchr-ui 묶음은 `on_arm`·`on_intel` 안의 `resource "porchr-ui"`, porchr-nvim 묶음은 `resource "porchr-nvim"`. `bin/porchr`·`bin/porchr-ui`, `share/porchr/plugins/porchr-nvim`. `depends_on`은 없다. brew 자리는 `Cellar/porchr/<판>/…`이고 porchr-ui가 실행 파일 옆 `../share/porchr/plugins`를 보는 길은 그대로다. 릴리스 자산의 formula는 `porchr.rb` 하나
- **확인 [조사, 2026-11-09]:** 임시 로컬 tap(`porchrtest/tap`, file:// 주소, Homebrew 7.0.12)에서 `brew install porchrtest/tap/porchr` 한 줄이 믿음 목록에 그 formula 하나만 더하고 깔린다. `brew test`가 지나고, 깐 뒤에는 짧은 이름(`brew info porchr`)도 된다. 데이터 폴더가 빈 채로 brew의 `porchr ui`를 띄우면 brew share의 porchr-nvim이 켜진다. 끝난 뒤 지우고 untap, 믿음 목록은 시험 전(`laishulu/homebrew/macism` 하나)으로, 내려받기 캐시도 지웠다. 이 Mac은 arm64만 묶어서 intel 줄은 확인하지 않았다 (release workflow가 두 target을 묶는다)
- 짧은 이름 `brew install porchr`는 homebrew-core에 들어간 뒤다 (지금 정하지 않아도 된다, 2026-11-08)

## 추가 (2026-11-21): 화면 묶음 porchr-code도 같이 깐다 (ADR-0039)
- [ADR-0039](0039-ui-engine-plugin-screens.md)로 porchr-ui는 그리는 엔진이 되고 화면(배치·트리·보드·머리줄·답 창·고르기 창·테마)과 normal 조작 플러그인은 화면 묶음 porchr-code에 있다. 그래서 **설치는 네 저장소를 서로 맞는 판으로 깐다:** porchr·porchr-ui·porchr-nvim·porchr-code
- **자리:** 설치 스크립트는 `~/.local/share/porchr/plugins/porchr-code/`, Homebrew는 `<prefix>/share/porchr/plugins/porchr-code` (porchr-ui가 이름 `porchr-code`로 찾는 두 곳). 깐 것 목록·지우기·작업본(`.git`)은 그대로 두기는 porchr-nvim과 같다. 소스에서 깔기(`--from-source`·`--source-dir`)도 porchr-code를 나란히 둔다
- **릴리스 자산:** `porchr-code-<판>.tar.gz` (git이 추적하는 파일). 판은 묶음 매니페스트 `porchr-bundle.toml`의 `version`, 릴리스 목록·`release.toml`에 `porchr_code`. release workflow는 그 줄의 판 태그를 받는다 (`--print-refs`의 `code=`)
- **판 맞추기:** 묶음 매니페스트와 묶음 안 플러그인 매니페스트마다의 `api`가 porchr-ui `PLUGIN_API`와 같아야 묶는다. porchr-ui는 판이 다른 플러그인을 읽지 않아, 맞지 않은 채 깔면 트리 같은 화면이 빠진다
- **처음 실행:** 깔린 조작 플러그인이 둘(porchr-nvim, `porchr-code.keymap`)이라 새로 깐 사람은 처음 실행 창에서 조작부터 고른다 (ADR-0039 "추가 (2026-11-20)"). 이미 쓰던 사람(권한 모드 답이 있다)에게는 묻지 않는다
- **확인:** `tests/install_test.sh`가 묶음·Homebrew 틀·처음 깔기·소스에서 깔기·지우기·작업본을 보고, 빈 HOME에서 깐 그대로 `porchr ui`를 따로 tmux에 띄워 조작 둘을 묻는 처음 실행 창과 깐 화면 묶음의 머리줄을 본다. Homebrew로 실제로 까는 것은 이번에 다시 하지 않았다 (formula 틀의 resource 하나만 더했고 Ruby 문법만 봤다)
