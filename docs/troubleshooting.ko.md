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
