[English](troubleshooting.md) · 한국어

# 문제 해결

porchr를 쓰다 만날 수 있는 문제와 그 원인·해결이다. 원인이 porchr 밖(터미널, 글꼴, 에이전트 CLI)에 있는 것도 적는다: porchr가 고칠 수는 없지만 찾는 길과 피하는 길을 남긴다.

## 한글이 엉뚱한 기호로 그려진다 (Ghostty, macOS)

**증상:** porchr-ui의 한글이 `ⓟ Ω ⅜ Ⅻ ☍ ╫ ☎` 같은 기호로 그려져 읽을 수 없다. 대화, 세션 트리, 머리줄, 질문 창 모두 그렇다. 영어·숫자·상자 그림 글자는 멀쩡하다. 한동안 그러다 저절로 풀리기도 한다. Ghostty 1.4.0, macOS, tmux 3.5a 안에서 봤다 (2026-11).

**porchr가 보낸 글은 멀쩡하다:** 깨져 있는 동안 tmux가 가진 화면을 읽으면(`tmux capture-pane -p -t <창>`) 한글이 그대로 있다. 글자는 바르게 갔고, 터미널이 그 글자의 모양을 그리는 단계에서 틀렸다.

**원인 (Ghostty의 대체 글꼴):** 주 글꼴(예: CaskaydiaCove Nerd Font)에 없는 글자를 Ghostty는 쓰는 동안 macOS의 글꼴에서 찾아 붙인다. 이 일이 일어난 Mac에서 Ghostty는 한글을 Arial Unicode MS로, `⤷`(U+2937)를 AppleGothic으로 그렸다 (`ghostty +show-face`로 확인했다). 깨진 화면의 기호는 **한글의 글리프 번호를 AppleGothic에서 찾고, 그 번호의 모양을 Arial Unicode MS에서 가져와 그린 것**과 한 글자씩 맞는다 (두 글꼴 파일의 표로 맞대 봤다):

| 원래 글 | AppleGothic의 번호를 Arial Unicode MS로 그리면 | 깨진 화면 |
|---|---|---|
| `흐름 4 U-f 마지막` | `ㆍ⅜ 4 U-f Ⅻ☍Ⅼ` | `ᄎ ⅜ 4 U-f XII♂ L` |
| `다음 작업 진행` | `Ὣ╜ ╺Ⓟ ☏ㄹ` | `Ώ┘ -ⓟ ☎ ㄹ` |
| `직전 작업 결과 보고` | `☎▥ ╺Ⓟ ᇟᇸ ≋ᇫ` | `☎▥ -ⓟ ⊞ ≋ △` |

화면에 `⤷`가 처음 나온 뒤에 깨졌다. 그 글자 때문에 AppleGothic을 새로 붙이면서 두 대체 글꼴을 섞은 것으로 본다 (이 계기는 다시 만들어 보지 못했다). Ghostty 쪽 문제라 porchr에서 고칠 수 없다. porchr는 에이전트가 낸 글을 그대로 보이니, 대체 글꼴이 필요한 다른 드문 글자로도 일어날 수 있다.

**해결:** Ghostty 설정(`~/.config/ghostty/config`)에서 주 글꼴 다음 줄에 한글 글꼴을 둔다. 뒤의 `font-family`는 대체 글꼴이다:

```
font-family = CaskaydiaCove Nerd Font
font-family = Apple SD Gothic Neo
```

그러면 한글은 Ghostty가 켤 때 정한 글꼴로 그려지고, 쓰는 동안 찾아 붙인 대체 글꼴과 섞이지 않는다. 바꾼 뒤 Ghostty를 다시 켠다 (설정 다시 읽기만으로는 글꼴이 바뀌지 않을 수 있다). 다른 한글 글꼴(D2Coding 등)을 둬도 된다.

**확인:** Ghostty가 고르는 글꼴을 묻는다. 한글과 `⤷`가 모두 둔 글꼴이면 된다:

```sh
ghostty +show-face --string="한글⤷"
```

macOS에서 `ghostty`가 `PATH`에 없으면 `/Applications/Ghostty.app/Contents/MacOS/ghostty`로 부른다.

## 다음 질문 추천이 안 뜬다

**증상:** 턴이 끝나도 빈 입력창에 흐린 다음 질문 추천(Tab으로 받는 글)이 뜨지 않는다. 잘 뜨다가 며칠씩 안 뜨기도 한다.

**porchr가 버린 것이 아니다:** 추천은 Claude Code가 턴 끝에 만들어 보내는 줄(`prompt_suggestion`)이고, porchr-ui는 온 것을 그대로 보인다. 그 세션의 원본 기록에 그 줄이 없으면 Claude Code가 만들지 않은 것이다:

```sh
porchr raw <세션> | grep -c '"type":"prompt_suggestion"'
```

**원인 (Claude Code가 만들지 않는 때):** porchr는 claude를 띄울 때 `--prompt-suggestions true`를 넘긴다 (`[claude] prompt_suggestions = false`면 넘기지 않는다). 그래도 Claude Code 2.1.330은 이럴 때 추천을 만들지 않는다 (그 실행 파일에서 확인했다. 판이 바뀌면 달라질 수 있다):

- **구독 사용량 상태가 `allowed`가 아닐 때:** 한도에 가까운 경고 구간(`allowed_warning`)이나 한도에 닿았을 때(`rejected`). 7일 창의 경고 구간이면 그 창이 풀릴 때까지 며칠씩 이어진다. 가장 흔한 까닭이다
- 대화 앞머리 (Claude의 응답 메시지가 둘 되기 전: 도구를 쓰지 않은 첫 턴 끝 등), 직전 응답이 API 오류일 때
- plan 모드일 때, 답을 기다리는 권한 요청이 있을 때
- 그 턴이 추가 사용량(usage credits)으로 과금될 때
- 프롬프트 캐시가 식었을 때 (직전 응답에서 캐시에 들지 않은 입력이나 새로 쓴 캐시가 많을 때 등)
- 만든 추천을 Claude Code가 걸러 낼 때 (너무 짧거나 길다, 여러 문장, 꾸밈, 평가하는 말, Claude 자신의 말투 등), 모델이 뻔한 다음 질문이 없다고 볼 때

**확인:** 사용량 상태는 `porchr usage`의 `상태` 줄이나 창 줄 끝으로 본다 (porchr-ui는 구독 사용량 창, 동작 `usage.view`). 설정 파일 `lang = "ko"`일 때:

```
claude  받은 때 11-22 07:56 · 세션 3f2a9c1b · 코어가 물은 값 (get_usage)
  상태 allowed_warning (가장 가까운 한도 seven_day)
  seven_day   81%  풀리는 때 11-26 02:00  allowed_warning
```

`allowed_warning`이나 `rejected`면 이 때문이다.

**해결:** 사용량 창이 풀리면(`풀리는 때`) 다시 뜬다. Claude Code는 경고 구간(`allowed_warning`)에서도 추천을 만들게 하는 환경 변수 `CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION=true`를 읽는다 (2.1.330). porchr는 이 변수를 정하지 않고, `CLAUDE*` 환경 변수는 claude에 넘기지 않는다. 쓰려면 설정 파일 `[claude] pass_env`에 그 이름을 적고, 코어를 띄우는 환경에 그 변수를 둔 뒤 코어를 다시 띄운다 (값은 코어의 환경에서 온다, [설정 안내](config.ko.md)). 추천 하나도 모델 호출이라, 한도에 가까운 때 사용량이 조금 더 든다.

## 검색이 색인이 없다고 한다

**증상:** `porchr search`나 porchr-ui의 세션 찾기가 `검색 색인이 없다 (코어가 색인을 열지 못했다. 코어 기록을 본다)`로 답한다.

**원인:** 코어가 뜰 때 상태 폴더의 `index.sqlite`를 열지 못해 색인 없이 돈다. 까닭은 `logs/core.log`에 있다. 세션 기록과 보드는 그대로다: 색인은 그것으로 만든다.

**해결:** 도는 턴이 없을 때 `porchr stop`, `index.sqlite`(옆의 `index.sqlite-wal`·`index.sqlite-shm`도)를 지운 뒤 `porchr reindex`.
