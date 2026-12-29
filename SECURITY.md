# Security · 보안

## Reporting a vulnerability

**Don't open a public issue.** Report it privately with GitHub's "Report a vulnerability" button in the Security tab of the affected repository ([porchr](https://github.com/porchr/porchr/security), [porchr-ui](https://github.com/porchr/porchr-ui/security), [porchr-nvim](https://github.com/porchr/porchr-nvim/security), [porchr-code](https://github.com/porchr/porchr-code/security)). If you are not sure which one, use porchr.

Please include the porchr version (`porchr --version`), what an attacker can do, and how to reproduce it. porchr has one maintainer, so replies are best effort; you will hear back before anything is published.

## Scope

In scope: the core daemon (its socket, session files, the MCP server it gives Claude), the `porchr` CLI, the install script and release archives, porchr-ui (including how it loads plugins and `init.lua`), porchr-nvim, and porchr-code.

Not in scope:

- The agent CLIs themselves: report to their makers (Claude Code: Anthropic, Grok: xAI, Antigravity CLI: Google, Codex CLI: OpenAI). porchr runs the CLI you installed and doesn't handle its login or credentials.
- Third-party plugins: report to their authors. A plugin is Lua code that runs inside porchr-ui with your user's rights; install only plugins you trust.
- What an agent does with permissions you granted, or in a permission mode you chose (auto, bypass).

## Supported versions

Only the latest release gets fixes while porchr is 0.x.

---

## 취약점 신고

**공개 이슈로 올리지 않는다.** 그 저장소 Security 탭의 "Report a vulnerability"(GitHub 비공개 신고)로 알린다 ([porchr](https://github.com/porchr/porchr/security), [porchr-ui](https://github.com/porchr/porchr-ui/security), [porchr-nvim](https://github.com/porchr/porchr-nvim/security), [porchr-code](https://github.com/porchr/porchr-code/security)). 어느 저장소인지 모르겠으면 porchr로.

porchr 판(`porchr --version`), 공격하는 쪽이 무엇을 할 수 있는지, 재현하는 법을 적어 준다. 관리하는 사람이 한 명이라 답은 할 수 있는 만큼이다. 무엇이든 공개하기 전에 먼저 답한다.

## 범위

범위 안: 코어 데몬(소켓, 세션 파일, Claude에게 주는 MCP 서버), `porchr` CLI, 설치 스크립트와 릴리스 묶음, porchr-ui(플러그인과 `init.lua`를 읽는 방식 포함), porchr-nvim, porchr-code.

범위 밖:

- 에이전트 CLI 자체: 만든 곳에 알린다 (Claude Code: Anthropic, Grok: xAI, Antigravity CLI: Google, Codex CLI: OpenAI). porchr는 사용자가 깐 CLI를 띄울 뿐이고 그 로그인·자격 증명을 다루지 않는다
- 제3자 플러그인: 그 제작자에게 알린다. 플러그인은 porchr-ui 안에서 사용자 권한으로 도는 Lua 코드다. 믿는 플러그인만 깐다
- 사용자가 허락한 권한, 사용자가 고른 권한 모드(auto, bypass)에서 에이전트가 한 일

## 고치는 판

0.x 동안은 가장 최근 릴리스만 고친다.
