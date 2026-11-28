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

## No next-prompt suggestion shows up

**Symptom:** when a turn ends, the dim next-prompt suggestion (the text you take with Tab) doesn't appear in the empty input box. It may work for a while and then not show up for days.

**porchr did not drop it:** the suggestion is a line Claude Code makes and sends at the end of a turn (`prompt_suggestion`), and porchr-ui shows what arrives as is. If the session's raw record has no such line, Claude Code didn't make one:

```sh
porchr raw <session> | grep -c '"type":"prompt_suggestion"'
```

**Cause (when Claude Code doesn't make one):** porchr passes `--prompt-suggestions true` when it starts claude (not with `[claude] prompt_suggestions = false`). Even so, Claude Code 2.1.330 makes no suggestion in these cases (checked in its executable; other versions may differ):

- **The subscription usage state isn't `allowed`:** the warning zone close to a limit (`allowed_warning`), or a reached limit (`rejected`). In the warning zone of the 7-day window this lasts for days, until that window resets. This is the most common reason
- Early in a conversation (before Claude's second response message: for example, at the end of a first turn that used no tools), or when the last response was an API error
- In plan mode, or while a permission request is waiting for an answer
- When the turn is billed to extra usage (usage credits)
- When the prompt cache is cold (for example, much of the last response's input wasn't cached, or a lot of cache was newly written)
- When Claude Code filters out the suggestion it made (too short or long, several sentences, formatting, evaluative words, Claude's own voice and so on), or the model sees no obvious next prompt

**Check:** see the usage state in the `status` line of `porchr usage`, or at the end of each window's line (in porchr-ui, the subscription usage window, action `usage.view`):

```
claude  received 11-22 07:56 · session 3f2a9c1b · asked by the core (get_usage)
  status allowed_warning (nearest limit seven_day)
  seven_day   81%  resets 11-26 02:00  allowed_warning
```

If it is `allowed_warning` or `rejected`, that is why.

**Fix:** suggestions come back once the usage window resets (the `resets` time). Claude Code reads an environment variable that makes suggestions in the warning zone (`allowed_warning`) too: `CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION=true` (2.1.330). porchr doesn't set it, and it doesn't pass `CLAUDE*` environment variables to claude. To use it, list the name in `[claude] pass_env` in the config file, put the variable in the environment the core starts in, and restart the core (the value comes from the core's environment, see the [configuration guide](config.md)). Each suggestion is a model call too, so it uses a little more of your usage while you are close to a limit.

## Search says there is no search index

**Symptom:** `porchr search`, or session search in porchr-ui, answers `there is no search index (the core could not open it; see the core log)`.

**Cause:** when the core started it couldn't open `index.sqlite` in the state folder, so it runs without one. The reason is in `logs/core.log`. Session records and boards are not affected: the index is built from them.

**Fix:** run `porchr stop` when no turn is running, delete `index.sqlite` (and `index.sqlite-wal` and `index.sqlite-shm` next to it), then `porchr reindex`.
