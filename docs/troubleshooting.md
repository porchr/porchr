English · [한국어](troubleshooting.ko.md)

# Troubleshooting

Problems you may run into while using porchr, with their causes and fixes. Problems whose cause lies outside porchr (the terminal, fonts, an agent CLI) are here too: porchr can't fix them, but this page says how to find and avoid them.

## Hangul is drawn as unrelated symbols (Ghostty, macOS)

**Symptom:** Korean text in porchr-ui is drawn as symbols like `ⓟ Ω ⅜ Ⅻ ☍ ╫ ☎` and can't be read: in the conversation, the session tree, the header line, and question windows alike. Latin letters, digits and box-drawing characters look fine. It may go away by itself after a while. Seen with Ghostty 1.4.0 on macOS, inside tmux 3.5a (2026-11).

**What porchr sent is fine:** while it is broken, reading the screen tmux holds (`tmux capture-pane -p -t <pane>`) shows the Korean text intact. The characters arrived correctly; the terminal went wrong when drawing their shapes.

**Cause (Ghostty's fallback fonts):** characters missing from the main font (for example CaskaydiaCove Nerd Font) are taken from macOS fonts that Ghostty finds while running. On the Mac where this happened, Ghostty drew Hangul with Arial Unicode MS and `⤷` (U+2937) with AppleGothic (checked with `ghostty +show-face`). The symbols on the broken screen match, character by character, **the glyph numbers of Hangul looked up in AppleGothic but drawn with the shapes Arial Unicode MS has at those numbers** (checked against the two font files' tables):

| Original text | AppleGothic's numbers drawn with Arial Unicode MS | Broken screen |
|---|---|---|
| `흐름 4 U-f 마지막` | `ㆍ⅜ 4 U-f Ⅻ☍Ⅼ` | `ᄎ ⅜ 4 U-f XII♂ L` |
| `다음 작업 진행` | `Ὣ╜ ╺Ⓟ ☏ㄹ` | `Ώ┘ -ⓟ ☎ ㄹ` |
| `직전 작업 결과 보고` | `☎▥ ╺Ⓟ ᇟᇸ ≋ᇫ` | `☎▥ -ⓟ ⊞ ≋ △` |

It broke right after `⤷` first appeared on screen. Our reading is that loading AppleGothic for that character made Ghostty mix up the two fallback fonts (we haven't been able to reproduce this trigger). The problem is on Ghostty's side, so porchr can't fix it. Because porchr shows the agent's output as is, any other rare character that needs a fallback font could set it off too.

**Fix:** in the Ghostty config (`~/.config/ghostty/config`), put a Korean font on the line after the main font. Later `font-family` lines are fallback fonts:

```
font-family = CaskaydiaCove Nerd Font
font-family = Apple SD Gothic Neo
```

Hangul is then drawn with a font fixed when Ghostty starts, and doesn't get mixed up with fallback fonts found while running. Restart Ghostty after the change (reloading the config may not change fonts). Another Korean font (D2Coding, for example) works too.

**Check:** ask Ghostty which font it picks. Both Hangul and `⤷` should come from the font you set:

```sh
ghostty +show-face --string="한글⤷"
```

On macOS, if `ghostty` isn't on your `PATH`, run `/Applications/Ghostty.app/Contents/MacOS/ghostty`.
