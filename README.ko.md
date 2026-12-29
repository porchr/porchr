[English](README.md) · 한국어

# porchr

코딩 에이전트 CLI를 UI와 떼어서 부린다. porchr는 이미 쓰는 에이전트 CLI(Claude Code, Grok, Antigravity, Codex)를 헤드리스 데이터 모드로 띄우고, 모든 세션을 코어 데몬에 두고, 어느 UI든 거기에 붙게 한다. UI를 꺼도 에이전트는 계속 돈다. 다시 켜면 하던 데서 잇는다.

![porchr-ui: 한 세션이 다른 세션에 메시지를 보내고, 창을 나누고 탭을 연다](docs/demo.gif)

*한 세션이 다른 세션에 메시지를 보내고, 창을 나누고 탭을 연다 (2배속).*

| 저장소 | 무엇 |
|---|---|
| **porchr** (여기) | 코어 데몬과 `porchr` CLI, 설치 스크립트 |
| [porchr-ui](https://github.com/porchr/porchr-ui) | 터미널 UI (`porchr ui`): 그리는 엔진이자 플러그인 플랫폼 |
| [porchr-code](https://github.com/porchr/porchr-code) | 기본 화면 묶음, 그리고 normal 조작 (Claude Code처럼 모드 없이) |
| [porchr-nvim](https://github.com/porchr/porchr-nvim) | 조작 플러그인: nvim/LazyVim식 키 (고른 것이 없을 때의 기본) |

**지금 상태: 0.2.0, 초기.** macOS(arm64, x86_64)에서 확인했다. Linux는 소스에서 빌드되지만 확인하지 않았다. 아래 설치 명령은 [가장 최근 릴리스](https://github.com/porchr/porchr/releases)를 깐다. 이 글은 아직 나오지 않은 판을 말할 때가 있다.

## 필요한 것

아래 에이전트 CLI 가운데 하나가 깔려 있고 로그인돼 있어야 한다. porchr는 그것을 깔지 않는다. 세션에 필요한 것이 없으면 알린다.

| 에이전트 | 다시 로그인하기 | 시험한 판 |
|---|---|---|
| [Claude Code](https://code.claude.com/docs) (`claude`), 기본 | `porchr login` | 2.1.355 |
| [Grok](https://x.ai/cli) (`grok`) | `porchr login --agent grok` | 1.0.116 |
| [Antigravity CLI](https://antigravity.google/docs/cli/) (`agy`) | `porchr login --agent antigravity` | 1.6.4 |
| [Codex CLI](https://github.com/openai/codex) (`codex`), 시험판 | `porchr login --agent codex` | 0.180.0, 실제 계정으로는 확인 못 함 |

권한 모드와 porchr가 할 수 있는 일은 에이전트마다 다르다: 안내서의 [Grok](docs/guide.ko.md#grok), [Antigravity](docs/guide.ko.md#antigravity), [Codex](docs/guide.ko.md#codex). Grok과 Antigravity는 porchr 0.2.0부터, Codex는 0.2.0보다 뒤의 판부터 된다.

## 설치

```sh
curl -fsSL https://github.com/porchr/porchr/releases/latest/download/install.sh | sh
```

또는 Homebrew:

```sh
brew install porchr/tap/porchr
```

어느 쪽이든 porchr·porchr-ui·porchr-nvim·porchr-code를 같이 깐다. 설치 스크립트는 셸 설정 파일, `~/.config`, 기록을 건드리지 않는다. `~/.local/bin`이 `PATH`에 없으면 더할 줄을 보여 준다.

- **업그레이드:** `porchr update`(0.2.0부터)가 깐 방법대로 올린다 (설치 스크립트를 다시 돌리거나 `brew upgrade porchr` 해도 된다). `porchr update --check`는 깐 판과 최신 판만 보인다. porchr가 저절로 새 판을 확인하지는 않는다. 돌고 있는 코어는 건드리지 않는다: 도는 턴이 없을 때 `porchr stop` 하면 다음 `porchr ui`가 새 코어를 띄운다.
- **지우기:** `curl -fsSL …/install.sh | sh -s -- --uninstall`, 또는 `brew uninstall porchr`. 기록(`~/.local/state/porchr`)과 설정(`~/.config/porchr`)은 남는다.
- **소스에서 (Linux는 이것만):** `curl -fsSL https://github.com/porchr/porchr/releases/latest/download/install.sh | sh -s -- --from-source` (cargo·git이 있어야 한다).

자세한 것: [설치](docs/guide.ko.md#설치).

## 처음 써 보기

```sh
cd ~/my-project
porchr ui
```

처음에는 porchr-ui가 어떤 조작으로 쓸지(nvim식 porchr-nvim, 또는 porchr-code의 normal 조작)와 새 세션을 어떤 권한 모드로 띄울지(manual, auto, bypass)를 묻는다. 나중에 `porchr setup --keymap <이름>`과 `porchr setup`으로 바꾼다.

그다음 시작 화면에서 `n`으로 새 세션을 열고, 입력창에 질문을 쓰고(porchr-nvim이면 먼저 `i`) Enter. 새 세션은 Claude Code로 연다. 다른 에이전트를 고르려면 `<leader>fA`(porchr-nvim)나 `Ctrl+X g`(normal 조작)를 누르거나, 설정 파일에 `default_agent`를 적는다 (0.2.0부터).

- **porchr-nvim:** `Space`를 누르고 잠깐 기다리면 다음 키가 뜨고, `<leader>sk`로 모든 키를 본다.
- **normal 조작:** 빈 입력창의 `?`가 키 목록이고, porchr 기능은 `Ctrl+X` 아래에 있다.

porchr-ui를 닫아도 에이전트는 멈추지 않는다: 코어가 하던 일을 마치고, porchr-ui가 띄운 코어는 그 뒤 스스로 꺼진다 ([`[core] on_ui_quit`](docs/config.ko.md#core)). 바로 끄려면 `porchr stop`.

셸에서도 같은 세션을 다룬다:

```sh
id=$(porchr new --cwd ~/my-project)
porchr prompt "$id" --wait "README를 요약해 줘"      # 턴이 끝날 때까지 보여 준다
porchr ls                                          # 세션 목록, 트리 차례
porchr ui "$id"                                    # porchr-ui로 열기
porchr search "릴리스 노트" --here                  # 이 폴더 아래 세션에서 찾기
```

`porchr --help`에 모든 명령이 있다.

## 설정

설정 파일은 `~/.config/porchr/config.toml`이다 (porchr는 읽기만 하고 쓰지 않는다):

```toml
lang = "ko"                          # "en" 또는 "ko". 없으면 영어
# default_agent = "grok"             # 새 세션을 Claude Code 대신 이 에이전트로. 0.2.0부터만: 0.1.x는 이것이 든 파일을 읽지 못한다

[claude]
default_permission_mode = "auto"     # 처음 실행 답보다 이긴다
default_model = "opus"               # 세션에서 고르지 않으면 이 모델로

[ui]
theme = "catppuccin-mocha"           # terminal(기본) · catppuccin-mocha · catppuccin-latte
```

모든 키: [docs/config.ko.md](docs/config.ko.md). porchr-ui의 키와 옵션은 `~/.config/porchr/init.lua`에 둔다. 터미널과 tmux에 넣으면 좋은 줄: [porchr-ui "추천 설정 한눈에"](https://github.com/porchr/porchr-ui/blob/main/docs/guide.ko.md#추천-설정-한눈에).

## 더 보기

- [자세한 안내서](docs/guide.ko.md): 코어가 하는 것, porchr가 claude 입력에 더하는 것과 출력에서 손대는 것, 세션·sub·흐름·캔버스, Grok·Antigravity·Codex
- [설정](docs/config.ko.md) · [문제 해결](docs/troubleshooting.ko.md) · [세션 상태](docs/session-states.ko.md)
- 개발: [README.dev.md](README.dev.md), [CONTRIBUTING.md](CONTRIBUTING.md), [SECURITY.md](SECURITY.md)

## 라이선스

[Apache-2.0](LICENSE). 이름은 [TRADEMARKS.md](TRADEMARKS.md).
