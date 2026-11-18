# 0022. 기본값과 사용자 설정의 층: 기본값이 먼저, 사용자 설정이 위에 얹혀 늘 이긴다, 덮는 규칙은 하나

- 상태: **확정 (원칙만, 2026-11-05 사용자 결정).** 철학 후보 I(`philosophy-research.md` 3장)를 PHILOSOPHY.md가 아니라 ADR로 두기로 했다. 아래 "빈 곳" 셋은 [0027](0027-user-lua-and-options.md)로 정함 (2026-11-06)

## 맥락
- porchr의 설정은 여러 곳에서 온다: 코어 내장 기본값, porchr-ui 내장 키맵·옵션·테마, 기본 플러그인(porchr-nvim), 사용자가 고른 플러그인, 설정 파일(`~/.config/porchr/config.toml`), 사용자 테마 폴더, 실행 중 고른 것
- 무엇이 이기는지가 곳마다 따로 적혀 있다 (`porchr-ui/src/plugin.rs` 머리글, `theme.rs`, `discover.rs`, `ui_config.rs`, ADR-0009)
- 조사에서 LazyVim이 이것을 한 규칙으로 밝힌다: "LazyVim comes with a set of default config files that will be loaded **before** your own." 덮는 법은 lazy.nvim 규칙 하나뿐이다

## 결정
- **기본값이 먼저 깔리고, 사용자 설정이 그 위에 얹혀 늘 이긴다.** porchr와 porchr가 깐 기본 플러그인은 사용자 설정을 덮지 않는다
- **덮는 규칙은 하나다: 뒤에 읽은 것이 이긴다.** 층 순서는 이렇다
  1. porchr 내장 (코어 기본값, porchr-ui 내장 키맵·옵션 기본값·내장 테마)
  2. 기본 플러그인 (porchr-nvim)
  3. 사용자가 고른 플러그인 (`[ui] plugins` 목록 순서, `--plugin`)
  4. 사용자 설정 (설정 파일, 사용자 테마 폴더)
  5. 실행할 때 준 것과 실행 중 고른 것 (`--permission-mode`, `Space uC` 테마. 그 실행이 끝날 때까지)
- 새 설정이나 옵션을 더할 때는 이 층 가운데 어디에 드는지 적는다

## 지금 코드 (2026-11-05)

| 무엇 | 지금 순서 (← 오른쪽이 이긴다) | 곳 |
|---|---|---|
| 코어 설정 | 내장 기본값 ← `config.toml` | `porchr-core/src/config.rs` |
| 키맵 | 내장 키맵 ← 플러그인 `keymap.set` (같은 모드·키·창이면 뒤가 이긴다) | `porchr-ui/src/plugin.rs` (`maps.retain` 뒤 더하기) |
| 테마 파일 | 내장 ← 플러그인 `themes/` ← `~/.config/porchr/themes/` (같은 이름이면 뒤가 이긴다) | `porchr-ui/src/theme.rs` |
| 테마·아이콘 고르기 | 플러그인 `porchr.opt.theme`·`icons` ← `[ui] theme`·`icons` ← `Space uC` | `porchr-ui/src/ui_config.rs` |
| 권한 모드 | Claude settings.json ← `default_permission_mode` ← `--permission-mode` | ADR-0009 |
| 그 밖의 `porchr.opt.*` | porchr-ui 기본값 ← 플러그인 (뒤 플러그인이 이긴다) | `plugin.rs` 머리글 |

모두 "뒤가 이긴다"를 따른다. 규칙을 한곳에 적은 적이 없었을 뿐이다.

## 빈 곳 (사용자 결정 전)
1. **사용자 Lua 파일이 따로 없다.** 사용자가 키를 더하려면 `[ui] plugins = ["porchr-nvim", "./mine.lua"]`처럼 목록을 다 적어야 하고, 목록을 적으면 기본 플러그인이 저절로 켜지지 않는다. LazyVim처럼 기본 플러그인 뒤에 늘 읽는 사용자 파일(예: `~/.config/porchr/init.lua`)을 둘지
2. **설정 파일이 이기는 `porchr.opt.*`는 칸이 있는 것(theme·icons)뿐이다.** 다른 옵션은 사용자 Lua로만 바꾼다. 설정 파일에도 칸을 열지, Lua 하나로 둘지
3. **기본값을 바꿀 때 기존 사용자를 지키는 장치가 없다** (LazyVim "existing installs keep their defaults"). 플러그인 API를 공개하는 P3에 필요하다

## 근거
- 사용자는 기본값을 믿고 쓰다가 바꿀 곳 하나만 고치면 된다. 어디서 무엇이 이기는지 찾아다니지 않는다
- 사용자 설정이 기본 플러그인 파일 안에 있지 않으니 업데이트가 덮지 않는다 (철학 후보 F, Arch `.pacnew`)

## 버린 대안
- **곳마다 따로 적기 (지금):** 규칙은 같은데 찾기 어렵다. 새 설정이 다른 규칙을 들여올 수 있다
- **사용자가 기본 플러그인 파일을 직접 고치기:** 업데이트가 덮는다

## 결과
- 새 설정·옵션을 더할 때 이 ADR의 층에 맞춘다
- 빈 곳 셋은 정하면 이 ADR을 고치지 않고 새 ADR로 정한다

## 다시 볼 때
- P3 플러그인 API를 공개할 때 (빈 곳 1·3)
- 사용자 설정과 기본값이 부딪혀 사용자 설정이 지는 경우가 나오면

## 추가 (2026-11-19): 화면이 플러그인으로 간 뒤의 층 ([0039](0039-ui-engine-plugin-screens.md))
- 규칙("기본값이 먼저, 사용자 설정이 늘 이긴다, 뒤에 읽은 것이 이긴다")은 그대로다. 층의 내용만 바뀐다
  1. porchr 내장: 코어 기본값, porchr-ui 엔진의 기본값(이름표 이름과 색 없는 꾸밈, 모드 없는 내장 키맵, 최소판). **내장 색 테마는 없다**
  2. 기본 플러그인: 조작 플러그인 하나(porchr-nvim, 또는 `porchr-code`의 normal 조작 `keymap/`)와 기본 화면 플러그인(`porchr-code`: 배치·트리·보드 창·머리줄·답 고르기·떠 있는 창·테마·아이콘)
  3. 사용자가 고른 플러그인 (`[ui] plugins`, `--plugin`)
  4. 사용자 설정 (`~/.config/porchr/init.lua`, 설정 파일, 사용자 테마 폴더)
  5. 실행할 때 준 것과 실행 중 고른 것
- 배치도 이 규칙을 따른다: 배치를 정하는 호출은 뒤에 부른 것이 이긴다. 그래서 사용자 `init.lua`가 기본 화면 플러그인의 배치를 덮는다
