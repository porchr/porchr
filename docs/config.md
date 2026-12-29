English · [한국어](config.ko.md)

# Configuring porchr

porchr reads two files that you write yourself:

- **`config.toml`**: settings for the core, the `porchr` CLI, and porchr-ui (TOML)
- **`init.lua`**: keys and options for porchr-ui (Lua, the same API as plugins)

porchr only reads them. It never creates or rewrites them, and neither does the install script. What you choose inside porchr, such as the first-run permission mode, is kept in the state folder instead. Without these files, porchr runs with its defaults.

## Where files live

| What | Default | Changed by |
|---|---|---|
| Config file | `~/.config/porchr/config.toml` | `PORCHR_CONFIG` (path of the file), otherwise `$XDG_CONFIG_HOME/porchr/config.toml` |
| User Lua file | `init.lua` next to the config file | moves with the config file |
| User themes | `themes/*.toml` next to the config file | moves with the config file |
| State folder | `~/.local/state/porchr/` | `PORCHR_STATE_DIR` |
| Data folder (installed plugins in `plugins/<name>/`, the screen bundle in `plugins/porchr-code/`, the install script's list `install.toml`) | `~/.local/share/porchr/` | `PORCHR_DATA_DIR`, otherwise `$XDG_DATA_HOME/porchr` |
| Core socket | `$TMPDIR/porchr/core.sock` | `PORCHR_SOCKET` (103 bytes at most) |

- `XDG_STATE_HOME` and `XDG_RUNTIME_DIR` are not read. Without `TMPDIR` (common on Linux) the socket is `/tmp/porchr/core.sock`.
- The socket's folder is made `0700` and the socket `0600`: only your user can connect.
- The core runs in the background. The first porchr command that needs it (`porchr ui`, `porchr new`, …) starts it, and the core keeps that command's environment. Use the same variables for every porchr command. After changing them, run `porchr stop` (when no turn is running) and start again. What a core porchr-ui started does when the last porchr-ui closes is [`[core] on_ui_quit`](#core).

In the state folder:

| Path | What |
|---|---|
| `sessions/<id>/` | One session: `session.json`, `events.jsonl` (common events), `raw.jsonl` and compressed `raw.NNNN.jsonl.zst` (the raw log: lines exchanged with the agent CLI), `inbox.jsonl` (mailbox messages not delivered yet; no file when empty) |
| `flows/<id>/` | One flow: `flow.json` and one report `NN-name.md` per step ([flows](#flow)) |
| `logs/core.log` | Core log. Config file problems the core finds are written here too |
| `core.lock` | Held by the running core: one core per state folder. A second core with the same state folder, or with another state folder on the same socket (the socket has its own lock, `core.sock.lock`), doesn't start: give it its own `PORCHR_STATE_DIR` and `PORCHR_SOCKET` |
| `setup.json` | First-run answers: the permission mode for new sessions, and the keymap plugin (only its name; porchr-ui reads it). `porchr setup` shows both, `porchr setup --keymap <name>` sets the keymap plugin |
| `trash/<id>/` | Deleted sessions (`porchr rm`, deleting in the session tree), one folder each (`<id>-<ms>` when the same session was deleted again). `porchr trash` lists them with their size, `porchr trash restore <entry>` restores one while the core runs, `porchr trash empty <entry>` or `--all` deletes them for good ([guide](guide.md#quick-start)) |
| `index.sqlite` | Search index. It can be deleted: `porchr stop`, then `porchr reindex` rebuilds it from the sessions |
| `commands.json` | Slash command lists remembered per agent and folder (for completion before the first prompt) |
| `folder-order.json` | The folder order you set in the session tree (`porchr ls` uses it too). Folders not in it follow by name |
| `usage.json` | The latest subscription usage per agent, as the agent CLI last reported it from any session or answered when the core asked a running claude (`source`: `event` or `get_usage`; `porchr usage`, the header line). It can be deleted with the core stopped: it fills again when the agent next reports |

Other variables, for development and diagnosis:

| Variable | What |
|---|---|
| `PORCHR_CLAUDE_BIN` | The claude executable the core runs (default: `claude` on `PATH`) |
| `PORCHR_GROK_BIN` | The grok executable the core runs (default: `grok` on `PATH`) |
| `PORCHR_ANTIGRAVITY_BIN` | The agy executable the core runs (default: `agy` on `PATH`) |
| `PORCHR_CODEX_BIN` | The codex executable the core runs (default: `codex` on `PATH`) |
| `PORCHR_BIN`, `PORCHR_UI_BIN` | The `porchr` and `porchr-ui` to run (default: the one next to the running program, otherwise `PATH`) |
| `PORCHR_SCREEN_DIR` | The screen bundle folder porchr-ui loads instead of the installed porchr-code. `porchr ui --screen <folder>` wins over it ([Plugins](#plugins)) |
| `PORCHR_UI_KEYLOG=<file>` | porchr-ui writes every terminal key event it receives to that file. It records what you type, so turn it on only to diagnose keys |
| `PORCHR_UI_CLIPBOARD=off` | porchr-ui doesn't touch the system clipboard (the screen tests use it) |

The install script has its own variables (`PORCHR_BIN_DIR`, `PORCHR_RELEASE_URL`, `PORCHR_GIT_URL`), listed at the top of [`install/install.sh`](../install/install.sh). `porchr update` reads `PORCHR_RELEASE_URL` too.

## config.toml

If the file doesn't exist, every value is its default. The file has two top-level keys (`lang` and `default_agent`), eight tables, and two lists (`[[defaults]]` and `[[pinned]]`, where each `[[…]]` header starts one entry). Each part is read by a different program:

| Part | Read by | A change applies |
|---|---|---|
| `lang` | core, CLI, porchr-ui, install script | Core: about a second later, for new text. CLI and install script: the next run. porchr-ui: the next start |
| `default_agent` | core | The next session created. porchr-ui reads it when it connects (restart it) |
| `[claude] default_permission_mode`, `default_model`, `default_effort` (`[grok]`, `[antigravity]`, `[codex]` too) | core | When a session's claude starts for the first time (about a second later, sessions not started yet show them: `default_model` and `default_effort` in their spec, `default_permission_mode` as the mode they would start with) |
| `[claude] prompt_suggestions`, `pass_env` (`pass_env` of `[grok]`, `[antigravity]` and `[codex]` too) | core | The next time the core starts a claude process. A running process keeps what it started with (`porchr close <session>` ends it; the next prompt starts a new one) |
| `[claude] auto_continue_at_usage_limit` | core | The next turn that ends at a usage limit |
| `[claude] session_title` | core | The next prompt |
| `[[defaults]]` | core | A main session: when its claude starts for the first time. A sub and a flow's next step: when they are created. About a second later, sessions not started yet show them (in their spec, and as the mode they would start with) |
| `[[pinned]]` | core | About a second later (porchr-ui's model window follows) |
| `[canvas] enabled`, `keep` | core | The next time the core starts a claude process. A running process keeps what it started with (`porchr close <session>` ends it) |
| `[ui_tools] enabled` | core | The next time the core starts a claude process (as with `[canvas]`) |
| `[core] on_ui_quit` | core | Read each time the last porchr-ui closes |
| `[core] prevent_idle_sleep`, `background_awake_hours` | core | About a second later |
| `[store] raw_keep_days` | core | When the core starts, then every hour |
| `[orchestration]` | core | The next request (send, spawn, a sub's turn end) |
| `[flow]` | core | The next handoff. The "tools that don't ask" set by `gate`, and the flow steps and the limit in the description of `flow_handoff`: the next time the core starts a claude process |
| `[ui]` | porchr-ui | The next porchr-ui start |

None of these needs a core restart.

**Mistakes.** Keys are checked:

- **Core** (the top level, `[claude]`, `[grok]`, `[antigravity]`, `[codex]`, `[[defaults]]`, `[[pinned]]`, `[canvas]`, `[ui_tools]`, `[core]`, `[store]`, `[orchestration]`, `[flow]`): an unknown key (a typo, or a porchr-ui key outside `[ui]`), a value of the wrong type, a `[[defaults]]` entry without `agent` or with a relative `path`, or a `[[pinned]]` entry without `name` or `agent` means the core can't read the file. Until you fix it, new sessions can't be created (`porchr new` stops with the error, and porchr-ui shows it when you start one), a session whose permission mode isn't decided yet doesn't start claude, and other sessions start claude with the `[claude]` defaults (a session whose model and effort aren't decided yet starts without `--model` and `--effort` and stays undecided: after the fix, the next launch decides them from the config file). `[canvas] keep` is left out (the canvas part of the instructions stays), the `[[pinned]]` list is empty, `on_ui_quit` in `[core]` uses its default, keeping macOS awake goes on with the values last read, and raw logs aren't deleted (noted only in `logs/core.log`).
- **porchr-ui** (`[ui]`): an unknown key or a value of the wrong type in `[ui]` means porchr-ui can't read `[ui]`. It shows a warning and uses the defaults for all of `[ui]`. A value it doesn't know (for example `notify = "loud"`) gives a warning, and that setting uses its defaults (the three `notify*` keys count as one setting).
- **`lang`**: a value other than `"en"` or `"ko"` runs in English with a warning (the CLI prints it, porchr-ui shows it, the core writes it in `logs/core.log`).

### lang

| Key | Type | Default | What it does |
|---|---|---|---|
| `lang` | `"en"`, `"ko"` | English | Language of porchr's own text. See [Language](#language) |

Put it at the top of the file, before any `[table]`: in TOML, a key after a table header belongs to that table. The install script, too, reads only a `lang` line before the first table.

### default_agent

| Key | Type | Default | What it does |
|---|---|---|---|
| `default_agent` | `"claude"`, `"grok"`, `"antigravity"`, `"codex"` | `"claude"` | The agent of a new session opened without picking one (`porchr new`, porchr-ui's new session). For another agent, use `porchr new --agent` or porchr-ui's agent picker. A sub session has its main session's agent unless one is picked (`porchr new --parent <main> --agent <name>`) |

Like `lang`, put it at the top of the file, before any `[table]`.

### [claude]

For Claude Code sessions. Sessions of other agents don't use it.

| Key | Type | Default | What it does |
|---|---|---|---|
| `default_permission_mode` | `"manual"`, `"auto"`, `"acceptEdits"`, `"plan"`, `"dontAsk"`, `"bypassPermissions"` | none | Permission mode for new sessions, passed as `claude --permission-mode`. It wins over the first-run answer (`[[defaults]]` entries win over it), and while it is set the first-run window doesn't open. Any other value stops the session's claude from starting, with an error. See [What wins](#what-wins) |
| `default_model` | string | none | Model for new sessions, passed as `claude --model`. The value is the name claude takes, as is: a name from the model list (porchr-ui's spec window, the `available_models` event), such as `opus`, `sonnet`, `haiku`, `claude-sonnet-4-6`. A value chosen in the session and `[[defaults]]` entries win. See [Model and effort](#model-and-effort) |
| `default_effort` | `"low"`, `"medium"`, `"high"`, `"xhigh"`, `"max"` | none | Effort for new sessions, passed as `claude --effort`. A value chosen in the session and `[[defaults]]` entries win. Any other value stops the session's claude from starting, with an error. claude lowers or ignores a level the model doesn't take (porchr keeps the spec and shows that they differ). See [Model and effort](#model-and-effort) |
| `prompt_suggestions` | bool | `true` | Passes `--prompt-suggestions true`: at the end of a turn claude suggests the next prompt, and porchr-ui shows it dimmed in an empty input box (Tab takes it). The same model makes the suggestion, so it uses a little more of your usage. `false` turns it off. Claude Code doesn't make one in some cases, such as the usage warning zone ([troubleshooting](troubleshooting.md#no-next-prompt-suggestion-shows-up)) |
| `pass_env` | list of names | `[]` | Environment variables to pass to claude although porchr removes them. porchr removes `CLAUDE*`, `ANTHROPIC*`, `HERDR_*`, `ORCA_*`, `TMUX`, `TMUX_PANE`, so that variables from wherever the core was started don't leak in and an API key doesn't replace your subscription login. Exact names, no patterns. Other variables are passed anyway. The values come from the core's environment. Passing `CLAUDE_CONFIG_DIR` also moves where porchr reads Claude Code's records (the adopt list, the checks before resuming) to that folder (otherwise `~/.claude`, [guide](guide.md#claude-code-files-porchr-reads)) |
| `session_title` | bool | `true` | Right after a session's first prompt is sent, porchr asks claude once for a session title (`generate_session_title`, while the turn runs; claude answers in about a second) and uses it as the session name (without an answer, it asks again; when claude answers with no title, say for a short prompt, it asks again with the next prompt's text; up to 3 times in all). It is one small model call, so it uses a little of your usage. Claude Code keeps the title in its own record too (`ai-title`). A name you give (`porchr rename`, porchr-ui) always wins. A prompt that is only a slash command is skipped and the next prompt is used. The first prompt itself never becomes the name: with `false`, or when no title comes, the session has no name and shows its id. If the file can't be read (a config error), porchr doesn't ask |
| `auto_continue_at_usage_limit` | bool | Claude Code's `autoContinueAtUsageLimit`, else `true` | When a turn ends at a subscription usage limit (the 5-hour limit etc.), porchr waits until the limit resets and continues a minute later with the message the Claude Code terminal sends in that case (`claude -p` doesn't do this itself). Up to 3 times in a row (a message you send, or a turn that ends for another reason, counts again); a limit more than 24 hours away isn't waited for; another message sent first, stopping a turn (`porchr cancel`, porchr-ui's stop key), closing the process, or a core restart ends the wait. Without this key porchr follows Claude Code's own setting, read as Claude Code reads it: `false` in a project or local settings file turns it off; otherwise managed settings, then `--settings`, then user settings decide. Recorded as `auto_continue` events |

The names removed and passed (never the values) are recorded every time claude starts, in the session's `agent_launch` event (`porchr events <session>`). Everything porchr adds to claude's input is in the core guide: [What porchr adds to claude](guide.md#what-porchr-adds-to-claude). The claude the core starts briefly without a session (to check the version, the login, and the model list, [claude started without a session](guide.md#claude-started-without-a-session)) follows the same rule: passing an API key or `CLAUDE_CONFIG_DIR` with `pass_env` makes it see that login and model list (those runs are recorded only in the core log).

### [grok]

For Grok sessions. The keys have the same names and meaning as in `[claude]`. A key left out follows Grok's own settings (`~/.grok/config.toml`), not the value in `[claude]`.

| Key | Type | Default | What it does |
|---|---|---|---|
| `default_permission_mode` | `"manual"`, `"auto"`, `"bypassPermissions"` | none | Permission mode for new sessions. Grok gets it when it starts, as `--permission-mode` (`default`, `auto`, `bypassPermissions`). See [Grok's permission mode](guide.md#grok) |
| `default_model` | string | none | Model for new sessions (`grok-4.7` …, a name from the model list) |
| `default_effort` | `"minimal"`, `"low"`, `"medium"`, `"high"`, `"xhigh"` | none | Effort for new sessions. If the model doesn't take the level, nothing is sent and porchr says so |
| `pass_env` | list of names | `[]` | Environment variables to pass to grok although porchr removes them. porchr removes `XAI_*`, `GROK_*` (except `GROK_HOME`), `CLAUDECODE`, `CLAUDE_CODE_*`, `HERDR_*`, `ORCA_*`, `TMUX` and `TMUX_PANE`. To use an API key instead of the account you logged in with: `["XAI_API_KEY"]` |

### [antigravity]

For sessions of the Antigravity CLI (`agy`). The keys have the same names and meaning as in `[claude]`. A key left out means Antigravity's default, not the value in `[claude]`.

| Key | Type | Default | What it does |
|---|---|---|---|
| `default_permission_mode` | `"manual"`, `"accept-edits"`, `"auto"`, `"plan"`, `"bypassPermissions"` | none | Permission mode for new sessions. `toolPermission` in Antigravity's own settings can win over it, and then porchr sends nothing. See [Antigravity's permission mode](guide.md#antigravity) |
| `default_model` | string | none | Model for new sessions (`gemini-helium` …, a name from the model list) |
| `default_effort` | `"none"`, `"low"`, `"medium"`, `"high"`, `"xhigh"`, `"max"` | none | Effort for new sessions. If the model doesn't take the level, nothing is sent and porchr says so |
| `pass_env` | list of names | `[]` | Environment variables to pass to agy although porchr removes them. porchr removes `GEMINI_API_KEY`, `ANTIGRAVITY_*`, `AGY_*` (except `AGY_CLI_*`), `CLAUDECODE`, `CLAUDE_CODE_*`, `HERDR_*`, `ORCA_*`, `TMUX` and `TMUX_PANE`. If you set agy up to use an API key instead of an account: `["GEMINI_API_KEY"]` |

### [codex]

For sessions of the Codex CLI (`codex`). The keys have the same names and meaning as in `[claude]`. A key left out follows Codex's own settings (`~/.codex/config.toml`), not the value in `[claude]`. It needs a porchr later than 0.2.0: with 0.2.0 or earlier this table keeps the whole config file from being read.

| Key | Type | Default | What it does |
|---|---|---|---|
| `default_permission_mode` | `"manual"`, `"auto"`, `"bypassPermissions"` | none | Permission mode for new sessions. It wins over `approval_policy`, `sandbox_mode` and `approvals_reviewer` in Codex's own settings. See [Codex's permission mode](guide.md#codex) |
| `default_model` | string | none | Model for new sessions (`gpt-6.2-sol` …, a name from the model list) |
| `default_effort` | `"none"`, `"minimal"`, `"low"`, `"medium"`, `"high"`, `"xhigh"`, `"max"`, `"ultra"`, `"persistent"` | none | Effort for new sessions. Which ones a model takes differs by model: the model list in porchr-ui shows them |
| `pass_env` | list of names | `[]` | Environment variables to pass to codex although porchr removes them. porchr removes `OPENAI_API_KEY`, `CODEX_*` (except `CODEX_HOME`, `CODEX_SQLITE_HOME` and `CODEX_CA_CERTIFICATE`), `CLAUDECODE`, `CLAUDE_CODE_*`, `HERDR_*`, `ORCA_*`, `TMUX` and `TMUX_PANE` |

### [[defaults]]

Model, effort, and permission mode per folder and per kind of session. A flat list: each `[[defaults]]` is one entry, one rule. Its conditions say which sessions it is for, its values what they get. One entry:

```toml
[[defaults]]
agent = "claude"
path = "~/work/api"
kind = "sub"
model = "sonnet"
effort = "medium"
permission_mode = "auto"
```

| Key | Type | Default | What it does |
|---|---|---|---|
| `agent` | string | (required) | Condition: the agent (`"claude"`, `"grok"`, `"antigravity"`, `"codex"`). Without it the config file can't be read: model and permission mode names differ by agent, so an entry for every agent would mean nothing |
| `path` | string | every folder | Condition: sessions in that folder and every folder under it. Absolute, or starting with `~/`; a relative path is a config error. Folders are compared as real paths (symlinks resolved) |
| `kind` | `"main"`, `"sub"`, `"flow"` | every kind | Condition: `main` a main session, `sub` a sub session, `flow` a flow's next step (the main a handoff creates) |
| `model` | string | none | Value: the model, as `default_model` in that agent's table |
| `effort` | `"low"`, `"medium"`, `"high"`, `"xhigh"`, `"max"` | none | Value: the effort, as `default_effort` in that agent's table. The names here are Claude Code's; see [`[grok]`](#grok), [`[antigravity]`](#antigravity) and [`[codex]`](#codex) for theirs |
| `permission_mode` | `"manual"`, `"auto"`, `"acceptEdits"`, `"plan"`, `"dontAsk"`, `"bypassPermissions"` | none | Value: the permission mode, as `default_permission_mode` in that agent's table. The names here are Claude Code's |

- **Which value wins**, field by field (model, effort, and permission mode are looked up separately, so an entry can set only one of them): a value chosen in the session > an entry whose `path` and `kind` both match > an entry with only `kind` matching > an entry with only `path` matching > (a sub, a flow's next step) the parent's or previous step's value > entries with only `agent` > `[claude] default_*` > (permission mode only) the first-run answer > none. Among matching `path` entries (also among those matching both), the deeper folder wins. Of entries with exactly the same conditions, the one written later wins, with no error, as in ESLint's flat config or EditorConfig. The full lists are in [What wins](#what-wins).
- **Folder values come before the parent's.** After you change the main's model to opus, a sub or a flow's next step started in a folder where a `path`-only entry says `model = "sonnet"` starts with sonnet. Otherwise a sub and a flow step, which always have a parent, would never use a `path`-only entry.
- **When the values are decided:** a main session, when its claude starts for the first time (until then the session list and the header line show its folder's values: the spec and the mode it would start with, following edits to the config file within about a second). A sub and a flow's next step, when they are created. A session split off by a fork or `/clear` keeps the spec of the session it came from (it is the same conversation).
- **Values are written as is and checked when used:** an unknown effort or permission mode stops that session's claude from starting, with an error (as with `[claude] default_*`). A sub that would get one is refused when it is created. For a flow's next step, an unknown permission mode is skipped and the step keeps the previous step's mode (noted in `logs/core.log`).
- The first-run window counts a `permission_mode` in an entry with only `agent` as a config value, so it doesn't ask. Entries with `path` or `kind` don't count: they don't cover every session.

Entries grouped by folder:

```toml
# ~/work/api: opus, and for subs sonnet with medium effort in auto mode
[[defaults]]
agent = "claude"
path = "~/work/api"
model = "opus"

[[defaults]]
agent = "claude"
path = "~/work/api"
kind = "sub"
model = "sonnet"
effort = "medium"
permission_mode = "auto"

# Every folder: high effort
[[defaults]]
agent = "claude"
effort = "high"
```

In `~/work/api` a main gets opus with high effort, and a sub gets sonnet with medium effort in auto mode, whatever its main uses.

### [[pinned]]

Named specs to pick in porchr-ui's model window. Each `[[pinned]]` is one entry, shown in the order you write them:

```toml
[[pinned]]
name = "Deep work"
agent = "claude"
model = "opus"
effort = "xhigh"
permission_mode = "auto"
```

| Key | Type | Default | What it does |
|---|---|---|---|
| `name` | string | (required) | The name shown in the window |
| `agent` | string | (required) | The agent it is for (`"claude"`, `"grok"`, `"antigravity"`, `"codex"`). It can be picked only in that agent's sessions |
| `model` | string | none (not changed) | The model it sets |
| `effort` | as `default_effort` in that agent's table | none (not changed) | The effort it sets |
| `permission_mode` | as `default_permission_mode` in that agent's table | none (not changed) | The permission mode it sets |

- porchr-ui's model window (porchr-nvim `<leader>bm`) shows them at the top, in a "Pinned" area at the same level as the agent areas (Claude …): the name on the left, `model · effort · permission mode` on the right. Choosing one changes only the fields it has, the same way as choosing them one by one in the window (`session.spec.set`). Entries for an agent other than the session's are dimmed and can't be chosen.
- Values are written as is: a value claude doesn't take is refused when you choose the entry. A missing `name` or `agent` means the config file can't be read (see Mistakes above).
- Other clients read the list with the core's `pinned.get` (result `{pinned: [...]}`: in the order written, entries for agents the core doesn't know included, empty when the config file can't be read) and get the `pinned.changed` notification when it changes. Edits apply about a second after you save.

### [ui]

Read only by porchr-ui (the core accepts the table without looking inside).

| Key | Type | Default | What it does |
|---|---|---|---|
| `plugins` | list of strings | (no key) the control plugin picked in the first-run window, else the installed porchr-nvim | Plugins to load, in order. An entry is the name of an installed plugin, the `<bundle>.<folder>` name of a control plugin in the screen bundle (`"porchr-code.keymap"`), or a path (it contains `/`, starts with `~` or `.`, or ends in `.lua`): a plugin folder with `porchr-plugin.toml`, or a `.lua` file. Relative paths start from the config file's folder. `[]` loads none of them (the built-in keymap; the screen bundle and `init.lua` are still read). Once you write the list, porchr-nvim isn't added by itself: include `"porchr-nvim"` to keep it. This list doesn't turn off the screen bundle (that is `disable`). See [Plugins](#plugins) |
| `disable` | list of strings | `[]` | Plugins of the screen bundle not to load: `"porchr-code.theme"` turns off one (`<bundle>.<folder>`), `"porchr-code"` the whole bundle. It is in the config file, not in Lua, because porchr-ui needs it before it loads any plugin |
| `notify` | `"bell"`, `"osc9"`, `"osc777"`, `"off"` | `"bell"` | How porchr-ui tells you about a new permission request, question, or plan approval, and the end of a turn (when and with what text is decided by the notify plugin of the porchr-code screen bundle; porchr-ui sends it this way: `porchr.desktop_notify`. Without that plugin there are none). `bell` rings the terminal bell (tmux marks the window in its window list). `osc9` (Ghostty, iTerm2, …) and `osc777` (Ghostty, rxvt-style terminals) ask the terminal for a desktop notification; inside tmux they need `set -g allow-passthrough on` |
| `notify_scope` | `"this"`, `"all"` | `"this"` | `this`: only the session this porchr-ui shows (in the current window, when the turn ends). `all`: every session. It applies to every kind below: with `all`, porchr-code's notify plugin also tells you about answer waits in other sessions and the ends of turns you started there, but a turn another session opened (a sub's turn) still needs `notify_message_turn_end`. A wait in another session shows as a notice in porchr-ui either way |
| `notify_wait` | bool | `true` | A new answer wait: permission request, question, plan approval, held message |
| `notify_turn_end` | bool | `true` | The end of a turn you started: a message from porchr-ui, `porchr prompt`, or `porchr send` (a turn porchr continued after a usage limit counts as the turn it continues). Not the turns the agent opened by itself (when a background task finished, …), another session opened, or a flow handoff opened. If background tasks (background commands, subagents) are still running when the turn ends normally, it waits and notifies once when the session is out of a turn with none left (a turn that ended with an error, or with the agent exiting, is notified at once). If a sub the session spawned is still working on the session's message, it waits for that too: once when the turn that went on from the sub's end report has also ended and the session is idle with no working sub (not with `notify_message_turn_end` on). A turn you stopped, or one ended by closing the agent process from this porchr-ui, isn't notified |
| `notify_message_turn_end` | bool | `false` | The end of a turn another porchr session's message opened: the turns of a sub a main session started, the main's turn opened by a sub's end report |
| `notify_flow_turn_end` | bool | `false` | The end of a turn a flow handoff opened (the first turn of the next step) |
| `input` | `"show"`, `"hide"` | `"show"` | Whether the input box is shown at start. `porchr ui --input show\|hide` wins. A hidden input box comes back with `input.toggle` (porchr-nvim `<leader>ui`, the normal controls `Ctrl+X I`) |
| `theme` | string | (no key) `porchr.opt.theme`; porchr-code sets `"terminal"` | Theme name. See [Themes](#themes) |
| `icons` | string (icon set name) | (no key) `porchr.opt.icons`, otherwise `"plain"` | `plain` is built into porchr-ui. `nerd` (Nerd Font glyphs for session states, tree folders, tools, block markers, the status lines) comes with porchr-code's `theme` plugin; the terminal decides the font. A set no plugin defines gives a warning, and porchr-ui uses `plain` |
| `transparent` | `true`, `false`, `"all"` | `false` | `true`: don't paint the theme's background (`Normal`'s bg). Floating windows, the selected line and search highlights keep theirs. `"all"`: floating windows' background (`NormalFloat`'s bg) isn't painted either; the selected line and search highlights still are. The window opacity is the terminal's (Ghostty `background-opacity`): a terminal doesn't make painted cells transparent, so a theme that paints its background (catppuccin) hides it |
| `hyperlinks` | `"auto"`, `"always"`, `"never"` | `"auto"` | Links in the conversation pane (link text with the visible address, links in tables, bare `http(s)://` addresses) as OSC 8 hyperlinks the terminal opens (Ghostty: Cmd+Shift+click while porchr-ui takes the mouse, the default; Cmd+click with the mouse off). Separate from porchr-ui opening a clicked link itself (a plain click in Ghostty and Warp on macOS, Ctrl or Alt+click elsewhere; `porchr.opt.mouselinks`, porchr-ui guide "Links"), which works with any value here. `auto`: on in the terminals Claude Code treats as supporting hyperlinks (Ghostty, iTerm2, WezTerm, kitty, VS Code, Alacritty, …, and inside tmux 3.4+); `FORCE_HYPERLINK=0`·`1` overrides. `true`·`false` are read as `always`·`never`. Inside tmux the outer terminal needs the `hyperlinks` feature in tmux.conf (`set -as terminal-features ',xterm-ghostty:hyperlinks'`, see the porchr-ui guide "In tmux") |
| `images` | `"auto"`, `"always"`, `"never"` | `"auto"` | Images that plugins place with `porchr.image` (kitty graphics protocol). `auto`: outside tmux porchr-ui asks the terminal at start; inside tmux it reads `allow-passthrough` (must be `on` or `all`) and the outer terminal's name from tmux, and draws when the outer terminal draws Unicode placeholders (Ghostty 1.4.0+, kitty 0.28.0+). `never`: no images (a blank box where one would be). `true`·`false` are read as `always`·`never`. Inside tmux, images under the text (backgrounds) also need an outer terminal that knows relative placements (Ghostty 1.4.0+, kitty 0.31.0+; see the porchr-ui guide "Images in plugins" and "In tmux") |

### [ui.background]

Background images: one under the whole screen, and one per window. Read by porchr-ui at start (and on `porchr.reload()`).

| Key | Value |
|---|---|
| `screen` | The screen background: an image path, or `"none"` |
| A window name | That window's background: an image path, `"none"` (no background there), or `"screen"` (the screen background shows there). Window names: `transcript`, `input`, and the screen plugins' windows (porchr-code: `tree`, `header`, `footer`, `progress`, `tasks`, `permission`, …), also a window another plugin adds |

```toml
[ui.background]
screen = "~/Pictures/bg.png"
tree   = "~/Pictures/tree.png"
input  = "none"
```

- A window's background covers that window, border included. The screen background fills the rest: the windows that show it, the borders, and the blank rows between windows. So one image for the whole screen is `screen` alone, and the tree on its own is `screen` plus `tree`.
- What you write here wins over what plugins set (`porchr.image.background` in a theme plugin, for example); keys you don't write are up to plugins. Without either: no screen background; windows show it, except the input box and floating windows (pickers, notifications, the completion menu …, and the tree when a narrow screen makes it float), so the text there stays readable. `input = "screen"` lets it show in the input box.
- Image paths: PNG, GIF (it plays in a loop), JPEG or WebP; `~/` is your home folder, and a relative path starts from the config file's folder. A config image covers the whole place (`fit = "cover"`). A value porchr-ui doesn't know, or an image it can't read, gives a warning and leaves only that key out.
- Backgrounds are images under the text, so they are drawn where those are: a terminal that draws kitty graphics, and inside tmux an outer terminal that knows relative placements (see `images` above). porchr-ui puts them under the text; with a theme that paints its background, over that color, otherwise under cells that have their own background color, so `transparent = true` keeps the selection and search highlights visible over the image.

### [canvas]

Canvases are Markdown files the agent writes in your project when you ask (an issue list, a work plan, a summary of the conversation): `.porchr/canvas/<name>.md` in the main session's folder, shared by every session in that folder ([guide](guide.md#what-the-core-does)). The agent writes them with its own tools under your permission mode; porchr only tells it when and where. porchr-ui shows them read-only and opens nothing else as a canvas; when the agent writes one, it tells you or opens it (`porchr.opt.canvas_open`, [porchr.opt](#porchropt)). Read when the core starts a claude process.

| Key | Type | Default | What it does |
|---|---|---|---|
| `enabled` | true / false | `true` | Put the canvas part in porchr's MCP instructions (when to write a canvas, and where). With `false` it is left out, and a sub in a folder below its main gets no `--add-dir` for the main's canvas folder. Canvas files you or the agent already wrote stay; the core still reports a canvas the agent writes (`canvas.written`) |
| `keep` | list of `{ name, desc }` | `[]` | Canvases a main session keeps up to date without being asked each time: `name` is the path below `.porchr/canvas/` without `.md` (`f-1/plan`), `desc` (optional) is what to write in it. Both go into the instructions as you wrote them. Subs don't get it. Empty: the agent writes a canvas only when you ask in that conversation |

- `name`: spaces around it and a trailing `.md` are dropped. An empty name, an absolute path, or one with `.`, `..` or an empty part is skipped and noted in `logs/core.log` (a canvas stays inside the canvas folder).
- An entry takes only `name` and `desc`. Any other key is an unknown key (see Mistakes above).
- Claude Code (2.1.355) cuts porchr's MCP instructions after 4,096 characters. porchr's own text stays within 3,000, which leaves about 1,000 characters for the names and `desc` in `keep`: past that the end of `keep` is cut, and the core log says so when a claude starts.
- `[board]` (the context board's settings in earlier versions) is no longer accepted: delete it.

### [ui_tools]

Two MCP tools that let the agent work with your porchr-ui screen: `ui_view` reads what is on it (tabs, windows, and the session or canvas each shows), and `ui_open` picks where to open a canvas or a session when you ask ("put the canvas on the right", "open that sub in a new tab"). They never move your focus, current tab or current window, and there is no tool that closes anything ([guide](guide.md#what-the-core-does)). Read when the core starts a claude process.

| Key | Type | Default | What it does |
|---|---|---|---|
| `enabled` | true / false | `true` | Give the agent the two tools and their descriptions. With `false` it doesn't get them (and doesn't know they exist) |

- `ui_view` only reads, so it doesn't ask; `ui_open` follows your permission mode (in manual it asks each time).
- This is separate from `porchr.opt.canvas_open`: that is what happens by itself when the agent **writes** a canvas, while `ui_open` is something you asked for, so it opens even with `canvas_open = "notify"`.

### [core]

The core's lifetime: what a core porchr-ui started does when the last porchr-ui closes, and keeping macOS awake while agents work.

| Key | Type | Default | What it does |
|---|---|---|---|
| `on_ui_quit` | `"drain"`, `"stop"`, `"keep"` | `"drain"` | When the last porchr-ui attached to a core porchr-ui started closes. `drain`: the core finishes its work in progress, then stops by itself. `stop`: porchr-ui stops the core too (if a turn is running, it asks first). `keep`: the core keeps running (as in earlier versions). Read each time the last porchr-ui closes |
| `prevent_idle_sleep` | bool | `true` | Keep macOS from going to sleep while a turn runs (one waiting for your answer too), and while an agent's background tasks are left (see the next key). `false` turns both off. A change applies about a second later |
| `background_awake_hours` | number (0 or more, fractions too) or `"unlimited"` | `3` | When only background tasks are left (a test run, a build, a dev server the agent started), how many hours after the last turn ended to keep macOS awake. After that the Mac may sleep even if a task is still running, so a dev server doesn't keep it awake for good. (Antigravity keeps its turn open while its background work runs, so for it this limit doesn't apply.) A new turn starts the count again. `0`: only while a turn runs (and up to 30 seconds after it when no task is left). `"unlimited"`: as long as a task is left. A change applies about a second later |

```toml
[core]
on_ui_quit = "keep"
background_awake_hours = 8
```

- **Which core:** only a core porchr-ui started (porchr-ui, opened directly or with `porchr ui`, starts one when no core runs), and only when the last porchr-ui attached to it closes. While another porchr-ui is attached, nothing happens. A core you started yourself (`porchr daemon`) or a CLI command started (`porchr new`, …) doesn't follow `on_ui_quit` and keeps running until `porchr stop`.
- **drain:** the work it waits for is turns running that don't wait for your answer, background tasks an agent left running (they end with the core; one that never ends, like a dev server, keeps the core running), the next step of an approved flow being started, and mailbox messages delivered at a turn's end (the turn they open is work too). A main whose turn only waits (`session_wait`) for sessions that wait for your answer or have nothing to do counts as waiting for your answer too. A core porchr-ui started that no porchr-ui attached to within 30 seconds (porchr-ui ended first) does the same as when the last one closes. When there has been no such work for 2 seconds, the core stops. If a porchr-ui attaches meanwhile, it stops draining and the core stays. It doesn't wait for turns waiting for your answer (a permission request, a question) or for sessions waiting for a usage limit to reset: they stop when the core stops. Their conversations stay and go on next time, but the continue after a usage limit doesn't come back with the next core. Mailbox messages not delivered yet, and an approved handoff whose next step hasn't started, are done when the next core starts.
- **stop:** if a turn is running (one waiting for your answer too) or an agent left background tasks, porchr-ui asks first: that work stops too, and answering no keeps porchr-ui open. If porchr-ui's connection is cut before it stops the core (the terminal closed, a signal), the core does what `drain` does.
- **After closing:** with `drain` or `keep`, porchr-ui prints in the terminal that the core is still running, how many turns are left, and `porchr stop` to stop it now (with `drain` and no work to wait for, the core stops right away and that line isn't there). `porchr status` shows a core porchr-ui started (how many porchr-ui are attached, what happens when the last one closes) and a core that is draining; `porchr status --json` has `core.startedByUi`, `uiClients`, `draining`.
- **prevent_idle_sleep:** any core, however it was started. While a session is in a turn, and for `background_awake_hours` after the last turn while background tasks are left, the core holds the two power assertions `caffeinate -is` holds: PreventUserIdleSystemSleep, and PreventSystemSleep, which works only on AC power and keeps a Mac that went to sleep once from dropping off again during a turn. `pmset -g assertions` shows them as "porchr: an agent turn is running" or "porchr: a background task is running". On battery only the first one works. The time the Mac spends asleep doesn't count toward the hours. When the work is done, the core holds them 30 seconds longer: the agent goes on by itself a few seconds after its last background task ends. The display still sleeps. **On battery, closing a laptop's lid still puts the Mac to sleep.** On AC power it may keep working with the lid closed and the display off until the core lets go: macOS decides. Other OSes (Linux, …) aren't kept awake yet. When the core ends, macOS drops the assertion.
- `[core]` came in 0.1.0 and `background_awake_hours` in 0.2.0: an earlier porchr (also a core still running from before an upgrade) can't read a config file that has a key it doesn't know (see Mistakes above).

### [store]

| Key | Type | Default | What it does |
|---|---|---|---|
| `raw_keep_days` | integer, 1 or more | none (never delete) | Delete compressed raw log chunks (`raw.NNNN.jsonl.zst`) last written more than this many days ago |

- The raw log is every line exchanged with the agent CLI. A part unused for a day is always compressed, whatever this setting says. The chunk being written is closed only while the session has no claude process running (after `porchr close <session>`, or after the core restarts). A compressed chunk keeps the time of its last write, and `raw_keep_days` counts from it.
- `events.jsonl` and `session.json` are never deleted. `0` deletes nothing (noted in `logs/core.log`). What was deleted is written in `logs/core.log`.
- Read a raw log with `porchr raw <session>`.

### [orchestration]

Coordination between sessions: sub sessions and the session mailbox ([guide](guide.md#what-the-core-does)).

| Key | Type | Default | What it does |
|---|---|---|---|
| `inbound` | `"accept"`, `"refuse"` | `"accept"` | `"refuse"`: no session accepts messages that another session's agent sends with `session_send` (or `porchr send --from`). The sender gets a tool error. Your own `porchr send`, a sub's first message at spawn, and a sub's result report are not affected |
| `notify_parent` | bool | `true` | When a turn of a sub spawned with `session_spawn` ends (a turn opened by a message from its main), its last message, as is, goes to the main's inbox; an idle main starts a turn with it. `false`: don't (the main gets results only with `session_wait`; the instructions say so too, from the next time the core starts a claude process) |
| `max_running_subs` | integer | `4` | How many subs of one main run at once (in a turn, or with messages waiting in their inbox). Above it, `session_spawn` answers with a tool error and creates nothing |

- When only the receiving session runs in bypass mode, a message from another session is held and asked as that session's permission request (`porchr allow <session>` delivers it, `deny` drops it). The request doesn't close at the end of a turn and comes back after a core restart. Not configurable.
- Each sending session can send 20 messages in 10 minutes (a `session_spawn` counts as one), an identical message from the same session that is still waiting is refused (`DUPLICATE_MESSAGE`), and an inbox holds at most 50. Not configurable.

### [flow]

Flows: hand off a step to the next main session with a fresh context ([guide](guide.md#what-the-core-does)).

| Key | Type | Default | What it does |
|---|---|---|---|
| `gate` | bool | `true` | When a step's main agent hands off with `flow_handoff`, ask you (as that session's permission request: approve · edit the report, then approve · reject). `false`: hand off without asking (up to `max_steps_without_allow`), and `flow_handoff` follows your permission mode (while the gate is on it is one of the tools that don't ask: your approval is the answer; a claude started with the gate on still asks after you turn it off). A handoff you make yourself with `porchr handoff` never asks |
| `max_steps_without_allow` | integer (1 or more) or `"unlimited"` | the number of `steps`, or `10` without them | With `gate = false`, how many steps a flow goes without asking: from that step on, an agent's `flow_handoff` is refused (the error names this key) and that step's first message tells it to report to you instead. You can still hand off (`porchr handoff`, porchr-ui). With both a number and `steps`, the smaller one. `"unlimited"`: no limit, past `steps` too; the description of `flow_handoff` tells the agent to keep handing off until the work you asked for is done, then report to you. It has no effect while the gate is on |
| `steps` | list of `{ name, desc }` | none | A fixed flow template: step names and order, for when you want every flow to go the same way. A handoff without a next step name gets the name after the current one (then "Step N" past the end). `desc` goes into that step main's first message as "This step: …". The steps also go into the description of `flow_handoff` in place of the guide on how to split work into steps (Claude Code 2.1.355 cuts the description of a tool it loads on demand after 16,384 characters, and after 4,096, like the instructions, when it is set to load every tool up front; so the core log notes a description over 4,096) |

- Without `steps`, a step's name is the one the handoff gives (`next_step`, `porchr handoff --next`), or "Step N" (English whatever `lang` is: step names go into the text porchr gives Claude). The description of `flow_handoff` tells the agent to settle the steps and where to stop with you when a flow starts, and to split work by checkable results and decisions, with about half of the context window per step as a rough size.
- **Handing off without ever asking:** `gate = false` plus `max_steps_without_allow = "unlimited"` lets the agents go step after step until one of them reports to you. With the gate off, `flow_handoff` follows your permission mode, so in Claude's bypass permissions mode nothing in a flow is asked at all. porchr then never stops such a flow by itself: end it (below) or stop the turn when you want it to stop.
- You end a flow yourself (`porchr flow end <flow or session>`, Ctrl+E in porchr-ui's flow view): it shows as ended, and its agents no longer hand off (refused without asking). You can still hand off from it, which reopens it, or reopen it with `porchr flow end --reopen`.
- A flow's source is `flows/<id>/` in the state folder (`flow.json`, one report `NN-name.md` per step). Edit the report file before approving and the edited text goes to the next step.

## What wins

One rule for everything: defaults come first and your settings go on top, so yours always win. When two places set the same thing, the one read later wins. The layers, in reading order:

1. porchr built-ins (core defaults, porchr-ui's built-in keymap, option defaults, its colorless default look, the `plain` icons; porchr-ui has no built-in color theme)
2. the default plugins: one keymap plugin (porchr-nvim, or the one picked in the first-run window) and the screen bundle (porchr-code)
3. plugins you chose (`[ui] plugins` in order, then `--plugin`)
4. your settings (the config file, `init.lua`, your themes folder)
5. what you give at launch or choose while running (`--permission-mode`, `--input`, a theme picked with `<leader>uC`)

### Permission mode

The first one found wins:

1. Session option: `porchr new --permission-mode <mode>`, or `porchr ui --permission-mode <mode>` for the sessions that porchr-ui creates
2. `[[defaults]]` entries for the session's folder and kind: `path` and `kind` both match > only `kind` > only `path` (the deeper folder first; of the same conditions, the one written later). See [`[[defaults]]`](#defaults)
3. A sub: its main's mode (the mode the main runs in now; in plan mode, the mode set for the main). A flow's next step: the mode set for the previous step (a mode changed inside that step doesn't carry over, except manual picked in a step that had no mode set)
4. `[[defaults]]` entries with only `agent` (the one written later wins)
5. `[claude] default_permission_mode`
6. First-run answer: `manual`, `auto`, or `bypass` (= `bypassPermissions`), kept in `setup.json`. It is chosen in porchr-ui's first-run window (it opens at start when there is neither an answer nor a config value), with `porchr setup` (a numbered choice, or `porchr setup --permission-mode manual|auto|bypass`), or with porchr-nvim `<leader>ap` (the normal controls `Ctrl+X p`)
7. None: porchr passes no `--permission-mode` and claude uses its own settings. Without a `defaultMode` there, `claude -p` (which porchr runs) starts in manual mode, unlike claude in a terminal. When it resumes a conversation, `claude -p` keeps only plan mode from the conversation history (if the last question was sent in plan mode); any other mode falls back to its own settings, and a mode changed with no question sent after it is not in that history at all. So when porchr resumes the same conversation (not a fork), it passes the mode you last chose for it (`origin` `agent`): if you changed the mode inside the session (Shift+Tab, `porchr mode`, the end of plan mode), the mode claude last reported, except plan when the history already keeps it. If you closed the session and went on with it in claude in a terminal, the mode it ran there last (the mode a question was sent in, or one picked with Shift+Tab and no question after it) wins over the one porchr knew, even if you didn't change it there: porchr reads it from the conversation history, from what was written after porchr last saw it (when it started claude and at each turn's end). A bypass mode chosen there is not carried over (porchr passes bypass only when you set it in porchr). If you never changed the mode in the session and didn't go on with it in a terminal, nothing is passed. The session still has no set mode

- Without a session option, a main's mode is decided when its claude starts for the first time and kept in the session; resuming it later uses the same mode, unless the mode was changed inside the session (Shift+Tab, `porchr mode`, the end of plan mode): then the mode claude last reported. A change to the config file or the answer applies to sessions whose claude hasn't started yet.
- A sub and a flow's next step get their mode when they are created. A sub whose main hasn't decided yet (and with no `[[defaults]]` value in 2) decides when it starts first: it takes the mode its main would start with, decided the main's own way (`[[defaults]]` for the main's folder with `kind = "main"` or no `kind`, then 4 to 7), and keeps it in both.
- A sub or a flow step that runs **another agent** than its main or the previous step doesn't use this order: it gets the stricter one of the starting session's mode and the mode set for that agent (`[[defaults]]` in 2, or 4 to 6), and manual if none is set ([guide](guide.md#what-the-core-does), "Mixing agents"). Its source is where that agent's mode was set if that is the one used, else `stricter`.
- A sub given another mode when it is created (`porchr new --parent … --permission-mode …`) is refused, and the error names the mode it will get.
- A session with a set mode (1 to 6) also resumes the same conversation (not a fork) in the mode last chosen for it: if you closed the session and went on with it in claude in a terminal, the mode it ran there last (as in 7: a question's mode, or Shift+Tab) wins over both the set mode and a mode changed inside the session (`origin` `agent`). porchr reads it as in 7, from what the conversation history got after porchr last saw it, and doesn't carry over a bypass mode chosen there. If it is the set mode, the set mode is passed as usual. The session keeps its set mode.
- Until it is decided, the session list shows the mode the session would start with now and where it comes from (`launchPermissionMode`, in the order above: a sub without a `[[defaults]]` value shows its main's mode, or the mode its main would start with; no field when nothing would be passed, or when the config file can't be read or names an unknown mode, since claude wouldn't start). It follows changes to the config file and the answer. `porchr spec <session>` shows it as `permission auto (config file, decided at launch)`.
- Esc in the first-run window saves nothing. Without an answer or a config file value porchr-ui asks again at the next start, and until then claude's own settings apply. Esc on the controls page at start only skips it for now: the controls are asked only on a first run, so once you answer the permission mode they are not asked again.
- The window offers three modes. For `acceptEdits`, `plan`, or `dontAsk`, use the config file or the session option.
- The mode porchr passed and where it came from (`session`, `config`, `setup`, or `agent` when it was changed in the session or in a terminal) are in the `agent_launch` event. `porchr ls` shows each session's mode (`mode=`): the mode porchr passes, `at_launch` (decided when its claude first starts), or `cli_settings` (none is passed).
- **bypass is chosen by name.** porchr always starts claude with `--allow-dangerously-skip-permissions` ([guide](guide.md#what-porchr-adds-to-claude)). It doesn't turn bypass on; it lets you switch any session to `bypassPermissions` at any time by naming it: porchr-ui's model window, `porchr mode <session> bypassPermissions`, `porchr spec <session> --permission-mode bypassPermissions`, `session.spec.set`. Without it Claude Code refuses to switch a running process to bypass. The next permission mode (porchr-ui's Shift+Tab, `porchr mode <session>` without a mode) skips `bypassPermissions`, except in a session whose set mode is bypass: it goes to claude the moment you press it, even during a turn, so passing through bypass on the way to auto would really be bypass for that moment (tools called then run without asking, and a sub that first starts then starts in bypass and stays so). Where Claude Code's settings disable bypass (`permissions.disableBypassPermissionsMode`), it stays blocked.
- porchr never turns on auto or bypass by itself.

### Model and effort

For a session's model and effort (the session spec), the first one found wins, field by field:

1. A value chosen in the session: `porchr new --model <model> --effort <level>`, porchr-ui's spec window (`/model` and `/effort` in the input box open it too; a [`[[pinned]]`](#pinned) entry picked there too), `porchr spec <session> --model <model> --effort <level>`, `session.spec.set`. A value picked by the agent that started this session counts here too (`model` and `effort` of `session_spawn`, `next_model` and `next_effort` of `flow_handoff`)
2. `[[defaults]]` entries for the session's folder and kind: `path` and `kind` both match > only `kind` > only `path` (the deeper folder first; of the same conditions, the one written later). See [`[[defaults]]`](#defaults)
3. A sub: its parent's value. A flow's next step: the previous step's value
4. `[[defaults]]` entries with only `agent` (the one written later wins)
5. `[claude] default_model` and `default_effort`
6. None: porchr passes no `--model` or `--effort`, and claude uses its own settings (Claude Code settings `model` and `effortLevel`) and the model's default

- A value porchr passes wins over the Claude Code settings `model` and `effortLevel`: claude reads its launch arguments before its settings files. porchr doesn't edit Claude Code settings files.
- A main's config file value is kept in the session when its claude starts for the first time; resuming it later uses the same value. A change to the config file applies to sessions whose claude hasn't started yet. Before that, a session's spec shows the config file value it will start with, from `config`.
- Sub sessions and the next step of a flow are decided when they are created: the `[[defaults]]` entries in 2 first, then their parent's (the previous step's) spec for the fields left. Folder values come before the parent's, so after you change the main's model to opus, a sub or a flow's next step started in a folder where a `path`-only entry says `model = "sonnet"` starts with sonnet (otherwise a sub and a flow step, which always have a parent, would never use a `path`-only entry). If the parent hasn't decided yet, it is decided then the parent's own way (`[[defaults]]` for the parent's folder with `kind = "main"` or no `kind`, then 4 and 5) and kept in both. Changing the parent later doesn't change the sub. A session split off by a fork or `/clear` continues the same conversation, so it keeps the spec as it is. A new main session (adopting included) takes none.
- An agent can pick the model and effort of a session it starts ("run this sub on opus"). What it picks comes before `[[defaults]]`; the tool description tells it to pick only when you asked for a model or the work clearly calls for a different one. It can't pick a permission mode. In a flow, a pick is for the next step only: the step after it takes what would have been used without the pick, and a value you change during the picked step carries on. The flow approval window shows the picked model and effort in its title. A model that isn't in the model list, or an effort the model doesn't take, makes no session and comes back as a tool error. When only the model is picked and the model doesn't take the effort that the rest of the order gives, no effort is passed.
- Changing the spec of a running session sends it right away when claude is idle (control requests `set_model` and `apply_flag_settings`); during a turn it is sent after that turn ends, before the next prompt. When claude isn't running, it is passed as launch arguments the next time claude starts. If claude refuses (an unknown model), the spec goes back to the previous value. If a value sent gets no answer (say claude ended right after), the spec block in the conversation closes with "no answer" (`agent_spec` `rejected`); the value stays and is passed at the next launch.
- When only some of the fields asked for could be changed (say the model and effort were taken but claude refused the permission mode), `session.spec.set` answers with a result instead of an error: its `failed` lists each field not changed (`model`, `effort`, `permission_mode`) with the reason (claude's own text). When none could be changed, it is an error as before. porchr-ui shows one notification with what changed and what didn't, and the header line shows the actual values. `porchr spec` prints the result, then the fields not changed on standard error, and exits with code 1.
- When you choose an effort for a session (`porchr new --effort`, the spec window, `porchr spec --effort`, `session.spec.set`) and the model list (`available_models`) gives that model's levels, only those levels are taken (otherwise `BAD_SPEC`; for a model not in the list, or one whose levels aren't given, the five above). Claude Code answers success even for a level it doesn't know and silently drops it, so there would be no way to tell whether the choice took. A config file value, and an effort cut down because you changed only the model, just show as different, as below.
- If claude accepts but reports a different value (a model that takes no effort, the model's effort ceiling, a fallback model when busy, a model claude switched to by itself in the session), porchr keeps the spec and only shows that they differ (`SessionInfo.spec.modelDiffers` and `effortDiffers`). It doesn't overwrite it, and resuming still starts with the spec.
- The values porchr passed and where they came from (`session`, `config`, or `agent_pick` when the agent that started the session picked it) are in the `model` and `effort` groups of the `agent_launch` event; changes and their results are in `agent_spec` events (`porchr events <session>`).

### Plugins

porchr-ui draws the screen; plugins decide how it looks and how you operate it. Plugins come from two places:

- **Plugins you choose**: `[ui] plugins` and `--plugin` (with neither: the keymap plugin picked in the first-run window, else the installed porchr-nvim). One of them can be a keymap plugin.
- **The screen bundle**: a folder of plugins that together make the screen. The default is porchr-code. Today it holds the keymap plugin `keymap` (the normal controls: Claude Code-like input without modes, loaded only when picked), `theme` (the themes and the `nerd` icons), `layout` (where the panes go), `tree` (the session tree), `statusline` (the header line, progress line, tasks line, hint line, input box title and the `/` search line), `transcript` (conversation decorations), `ask` (the answer pane), `confirm` (the confirm window), `pickers` (the which-key window, the completion menu, the picker `porchr.ui.select`, the list windows (keymap list, past notifications, theme picker, flow view, session info, subscription usage), the session picker, session search, rename, new-session folder picker and adopt windows, and the first-run window) and `notify` (the notification window and desktop notifications). When one of these plugins is off, porchr-ui draws a minimal, colorless version of the parts that answer or take your input (answer pane, confirm window, first-run window, completion menu, search line, status line, notifications); the tree, the which-key window, the list windows and the session picker, session search, rename, folder picker and adopt windows are simply not there (their keys say no plugin registers them).

porchr-ui loads, in this order (a later one wins, see [What wins](#what-wins)):

1. The keymap plugin (only one, see below)
2. The screen bundle, in the order of its `plugins`
3. The other plugins you chose: `[ui] plugins` in order, then `--plugin <folder|file.lua>` (may be repeated)
4. `init.lua` next to the config file

Which ones:

- `[ui] plugins` if the key is there; otherwise the control plugin picked in the first-run window, else the installed porchr-nvim; with `--plugin`, neither of those. `[ui] plugins` and `--plugin` don't turn off the screen bundle: `[ui] disable` does.
- The keymap plugin: with `--plugin` or `[ui] plugins`, the keymap plugin in that list (none there: the built-in keymap, `[ui] plugins = []` too) > the one picked in porchr-ui's first-run window (kept in `setup.json`, never in this file; it takes the default's place only) > the installed porchr-nvim. A keymap plugin turned off with `[ui] disable` doesn't load either way. The first-run window asks it before the permission mode on the first run, when neither `--plugin` nor `[ui] plugins` is given and at least two are installed (porchr-nvim, `porchr-code.keymap`); porchr-ui reloads its plugins when you pick. With `[claude] default_permission_mode` (or a `permission_mode` in a `[[defaults]]` entry with only `agent`) set, the window doesn't open at start, so the controls aren't asked either (porchr-nvim, unless `[ui] plugins` names another or you pick with `porchr setup --keymap`). Pick again with `setup.keymap` (porchr-nvim `<leader>ak`, the normal controls `Ctrl+X k`) or `porchr setup --keymap <name>`. If the picked one is no longer installed, porchr-ui says so and uses porchr-nvim.
- `porchr ui --no-keymap`: no keymap plugin; porchr-ui's built-in keymap. The screen bundle, the other plugins, and `init.lua` still load.
- `porchr ui --no-plugins`: nothing. No screen bundle, no `init.lua` either: porchr-ui's colorless minimal screen with the built-in keymap.

**Keymap plugin.** A plugin whose manifest says `kind = "keymap"` takes the key input and decides how you operate porchr-ui; porchr-nvim is one (`style = "nvim"`), the screen bundle's `porchr-code.keymap` another (`style = "normal"`: write it as `[ui] plugins = ["porchr-code.keymap"]`). porchr-ui loads only one: if two are listed, it loads the later one and skips the earlier one with a notice. It loads first, wherever it is in the list. There is no separate setting for the way you operate: it is the keymap plugin you load. Lua `porchr.style()` returns its `style` (nil without a keymap plugin).

**Screen bundle.** porchr-ui looks for it apart from the keymap plugin. The first one it can read is used:

1. `porchr ui --screen <folder>`, otherwise the environment variable `PORCHR_SCREEN_DIR`. Only that folder: if it isn't a bundle porchr-ui can read, porchr-ui says so and runs without a bundle (it doesn't fall back to the installed one)
2. `plugins/porchr-code/` in the data folder
3. `../share/porchr/plugins/porchr-code/` next to the porchr-ui executable (Homebrew; both the path it was started from and the path with links resolved)

If none is found, porchr-ui runs without it, so there is no theme (the colorless default, see [Themes](#themes)). If an installed bundle can't be read (an older plugin API, a broken `porchr-bundle.toml`) and no other can, porchr-ui says why. A bundle has `porchr-bundle.toml` at its top: `name`, `version`, `api` (the plugin API, as in a plugin manifest), `plugins` (the plugin folders to load, in this order), `keymaps` (keymap plugin folders the bundle carries; they don't load with `plugins`). A plugin in a bundle is named `<bundle>.<folder>`, for example `porchr-code.theme`, in notices, in the theme picker, and in `[ui] disable`.

**Manifest.** A plugin folder has `porchr-plugin.toml`: `name`, `version`, `api`, `entry` (the start file, default `init.lua`), and optionally `kind`: `"keymap"` (a keymap plugin: key input only), `"screen"`, or `"theme"`; without it, any other plugin (another value: the plugin is skipped with a warning). `style` is for keymap plugins only: the name of the way of operating, for example `"nvim"`. `description` (one line, or `{ en = "…", ko = "…" }`) is shown when picking a keymap plugin in the first-run window.

- A name is looked up first in `plugins/<name>/` in the data folder (the install script puts it there), then in `../share/porchr/plugins/<name>/` next to the porchr-ui executable (Homebrew; both the path it was started from and the path with links resolved). If both have it, the first one that loads wins; if that one has an older plugin API or a broken manifest, porchr-ui says so and uses the next.
- A plugin or bundle whose `api` isn't the one porchr-ui knows (now `3`) is skipped with a warning. The same start file is loaded only once.
- Everything loads into one Lua state, in order. If a plugin fails while loading (a Lua error), porchr-ui shows a warning, undoes only what that plugin registered and goes on with the next one (the other plugins keep working). If every plugin you chose (outside the screen bundle) fails, it says it runs with the built-in keymap. For `init.lua`, see [init.lua](#initlua).
- The plugin API is described in [porchr-ui docs/plugin-api.md](https://github.com/porchr/porchr-ui/blob/main/docs/plugin-api.md).

### Theme, icons, and the rest

| Setting | Order (left wins) |
|---|---|
| Theme | `<leader>uC` (until porchr-ui closes) > `[ui] theme` > `porchr.opt.theme` (porchr-code's `theme` plugin sets `terminal`; `init.lua` can change it) > no theme: porchr-ui's colorless default |
| Theme files with the same name | your `themes/` > a plugin's `themes/` (there are no built-in ones) |
| One highlight name | `porchr.hl.set` in a plugin or `init.lua` (a later one wins) > the theme file > porchr-ui's default > a plugin's default (`porchr.hl.set(name, { …, default = true })`) |
| Icons | `[ui] icons` > `porchr.opt.icons` > `plain` |
| Backgrounds (each key) | `[ui.background]` > a plugin's `porchr.image.background` > none (windows show the screen background, except the input box and floating windows) |
| Keymap plugin | `--no-keymap` (none) > the later one when two are listed |
| Input box at start | `--input` > `[ui] input` > `show` |
| `porchr.opt.*` | `init.lua` > plugins (a later one wins) > porchr-ui defaults |
| Keymaps (same mode, keys, and window) | `init.lua` > plugins (a later one wins) > built-in keymap |

## init.lua

- `init.lua` next to the config file (default `~/.config/porchr/init.lua`).
- porchr-ui reads it every time it starts, after the keymap plugin, the screen bundle, and the plugins you chose, so what it sets wins. You don't need to write `[ui] plugins` to change one key.
- porchr never creates it. Create it yourself when you need it.
- If it fails (a Lua error), porchr-ui shows a warning and runs without it. The plugins still load.
- `--no-plugins` skips it. With `[ui] plugins = []` or `--no-keymap` it is still read.
- It uses the same `porchr` Lua API (Lua 5.4) as plugins: [porchr-ui docs/plugin-api.md](https://github.com/porchr/porchr-ui/blob/main/docs/plugin-api.md) (and the top comment of [`src/plugin.rs`](https://github.com/porchr/porchr-ui/blob/main/src/plugin.rs), in Korean). The API can change until it is published as stable.
- Mode names such as `"normal"` come from the keymap plugin. porchr-nvim defines `normal`, `insert`, `replace`, `visual`, `vline`, `vblock`. The normal controls (`porchr-code.keymap`) define one mode, `chat`, so keys you bind in `"normal"` don't work with them.

```lua
-- The leader key is a comma instead of Space (key names such as <leader>ac then mean ",ac")
porchr.opt.leader = ","

-- Q in NORMAL stops the running turn (porchr-nvim also has <leader>ac)
porchr.keymap.set("normal", "Q", "agent.cancel", "Stop turn")

-- The session tree shows every session at start, not only those under the folder porchr-ui was started in
porchr.opt.tree_scope = "all"

-- Stay in INSERT after sending (porchr-nvim turns this on)
porchr.opt.normal_after_submit = false

-- Your own color for one highlight name; it stays when you switch themes
porchr.hl.set("Accent", { fg = "magenta", bold = true })
```

- **The leader key** is an option here, not in `config.toml` (keys and options live in `init.lua`): `porchr.opt.leader = ","` as above. Key names are written like LazyVim's docs (`<leader>ac`); the keymap list (`<leader>sk`) says in its title what the leader is (`<leader> = Space`).
- `porchr.keymap.set(mode, keys, action, desc)`: keys in vim notation (`"gg"`, `"<leader>c"`, `"<C-d>"`). The action is an action name, `"mode.<name>"`, or a Lua function. The fourth argument can also be a table `{ desc = "…", win = "tree", hidden = true }`.
- See every key and its action with `<leader>sk` (porchr-nvim). Action names are in the top comment of `src/plugin.rs` (in Korean) and in `Action::name` in [`src/keymap.rs`](https://github.com/porchr/porchr-ui/blob/main/src/keymap.rs).
- The [porchr-nvim guide](https://github.com/porchr/porchr-nvim/blob/main/docs/guide.md) ("CJK input methods") has an `init.lua` example that switches the macOS input source when you leave INSERT.

## porchr.opt

Set them in a plugin or `init.lua`. porchr-ui reads them once, after the plugins and `init.lua` have loaded; a later change has no effect until the next start. The porchr-nvim column is what porchr-nvim sets (— means it keeps the porchr-ui default), so with the default plugins that is the value in effect, except `theme`, which the screen bundle porchr-code sets. With the normal controls (`porchr-code.keymap`) instead of porchr-nvim, that plugin sets `builtin_keys = false`, `hangul_keys = true`, and `clipboard = "unnamedplus"`, and the others keep the porchr-ui defaults.

| Option | porchr-ui default | porchr-nvim | What it does |
|---|---|---|---|
| `leader` | `" "` | `" "` | The key `<leader>` stands for in keymaps (for example `","`). Hints and the which-key window write it as `<leader>` |
| `hangul_keys` | `false` | `true` | In modes that don't take text, a Korean (Dubeolsik) jamo works as the QWERTY key in the same place (`ㅓ` = `j`) |
| `builtin_keys` | `true` | `false` | `false` turns off porchr-ui's built-in global keys (Ctrl+Q etc., Tab) and the default keys of the conversation pane and session tree. Unbound keys do nothing. The input box editing keys (Enter to send, BS, arrows, …) stay |
| `timeoutlen` | `300` | `300` | Milliseconds after the first key of a multi-key binding until the which-key window opens |
| `hintline` | `true` | `false` | The bottom hint line. `hintline` and `header_buttons` belong to porchr-code's `statusline` plugin (it reads them when it draws, so they work from `init.lua`), not to porchr-ui |
| `header_buttons` | `true` | — | A button at the left end of the header line that opens and closes the session tree (`◧`) with a click |
| `input_title` | `true` | — | The mode and the keys being pressed in the input box title (` Input · NORMAL · d2 `, an option of porchr-code's `statusline` plugin). `false`: that plugin leaves the input box title alone, for when your `init.lua` sets it with `porchr.win.set_config("input", { title = … })` |
| `tree_width` | `32` (16–80) | — | Session tree width in columns. The three `tree_*` options belong to porchr-code's `tree` plugin (it reads them when it first draws, so they work from `init.lua`), not to porchr-ui |
| `tree_open` | `false` | — | Open the session tree at start (focus doesn't move to it) |
| `tree_scope` | `"under"` | — | What the session tree shows at start: `"under"` the folder porchr-ui was started in (`--cwd`) and the folders under it, `"all"` every session. `tree.scope` (`H` in the tree with porchr-nvim) switches it until porchr-ui closes. Another value gives a warning |
| `canvas_open` | `"notify"` | — | When the agent writes a canvas in a session the current tab shows: `"notify"` tells you with the key that opens it (porchr-nvim `<leader>fc`, normal controls Ctrl+X E), `"split"` splits the current window toward `canvas_split`, `"window"` shows it in the current window, `"tab"` puts it in a new tab at the end (the tab doesn't change). A canvas already shown in the tab is only redrawn; the focus stays where it was |
| `canvas_split` | `"right"` | — | Where `canvas_open = "split"` and the open key put the canvas: `"right"`, `"left"`, `"below"`, `"above"` |
| `transcript_padding_top` | `1` (0–3) | — | Blank lines above the conversation pane only (`0` for none); the session tree still reaches the top of the screen. The padding shrinks when the conversation pane would get lower than 3 lines, and the notices at its top right move down with it |
| `mouse` | `true` | — | porchr-ui takes the mouse: a click moves the focus to that window, a click on a button in a plugin window runs its action, and the wheel scrolls the window under it. The terminal's own text selection (drag to copy) then needs Shift+drag (Ghostty). Drag to select inside the conversation pane and the input box isn't there yet: use Shift+drag, or visual mode and `y`. `false` turns it off |
| `clipboard` | `""` | `"unnamedplus"` | `"unnamedplus"`: `y` `d` `c` `x` also go to the system clipboard and `p` takes from it (pbcopy·pbpaste on this computer; over SSH, OSC 52 to the terminal, which can't be read back) |
| `autoindent` | `false` | `true` | New lines (`o` `O`, a line break in INSERT) follow the indentation of the line above. A line left with only indentation is cleared, `cc` `S` keep the indentation, and BS in leading spaces deletes `shiftwidth` spaces |
| `shiftwidth` | `2` (1–16) | `2` | Spaces for `>>` `<<`, indenting in INSERT, and BS in leading spaces. Indentation is always spaces |
| `normal_after_submit` | `false` | `true` | After sending from INSERT, go to normal mode once the core accepts it. If it couldn't send because a turn is running, stay in INSERT |
| `ignorecase` | `false` | `true` | `/` search ignores case |
| `smartcase` | `false` | `true` | With `ignorecase`, a search with an uppercase letter matches case |
| `hlsearch` | `true` | — | Highlight matches |
| `incsearch` | `true` | — | Move to matches while typing |
| `wrapscan` | `true` | — | Searches wrap around the end |
| `completion` | `{ ghost = true, auto_show = false, min_length = 2, docs = true }` | — | `ghost`: show the rest of the first word candidate dimmed (Tab takes it). `auto_show`: open the word menu while typing (by default only when you open it). `min_length` (1–10): from how many characters. `docs`: the slash command description window. Fields you leave out keep their defaults |
| `theme` | none | — | A plugin's default theme; porchr-code's `theme` plugin sets `"terminal"`. `[ui] theme` wins. With no theme at all, the colorless default |
| `icons` | `"plain"` | — | A plugin's default icon set (`plain`, or a set a plugin defines with `porchr.icons.set`, such as porchr-code's `nerd`). `[ui] icons` wins |

A number outside the range in parentheses is clamped to it.

## Themes

- porchr-ui itself has no color theme. Without one it draws with its colorless default (bold, reverse, and dim only).
- The default themes come with the `theme` plugin of the screen bundle porchr-code (`theme/themes/*.toml`): `terminal` (the default it sets; the terminal's 16 ANSI colors, so it follows your terminal's theme, plus Claude Code's 256-color values for a few names), `catppuccin-mocha`, `catppuccin-latte` (24-bit colors; they paint the whole screen with their background).
- Your theme files: `themes/*.toml` next to the config file (`~/.config/porchr/themes/`). porchr-ui also reads `themes/*.toml` in the folder of each plugin it loads (a plugin turned off with `[ui] disable` brings none). A theme's name is its `name`, otherwise the file name.
- Theme files are read when porchr-ui starts.
- To keep a theme, write `[ui] theme = "<name>"`. `<leader>uC` (porchr-nvim; `Ctrl+X T` with the normal controls; action `theme.pick`) previews each theme as you move the cursor; Enter picks, Esc goes back. The pick lasts only until porchr-ui closes, because porchr doesn't write to `~/.config`. The picker shows where each theme comes from (`User`, or `Plugin porchr-code.theme`).
- A theme name that doesn't exist gives a warning, and porchr-ui uses the colorless default.

The full format and the list of porchr-ui's highlight names are in porchr-ui's [plugin API reference](https://github.com/porchr/porchr-ui/blob/main/docs/plugin-api.md#theme-files). The default theme files in porchr-code's [`theme/themes/`](https://github.com/porchr/porchr-code/tree/main/theme/themes) are a good start to copy; a copy with the same name in your `themes/` replaces that theme.

```toml
name = "my-theme"           # without it, the file name
background = "dark"         # "dark" | "light" (shown in the picker)
desc = { en = "My colors", ko = "내 색" }  # optional: the picker's description (one string, or one per language)

[palette]                   # optional color names, used in [hl]
base = "#1e1e2e"
text = "#cdd6f4"

[hl]
Normal = { fg = "text", bg = "base" }
CurSearch = { fg = "base", bg = "red", bold = true }
TreeFolder = { link = "Info" }               # follow another name
AgentBusy = { link = "Warn", bold = false }  # follow it, with a change
```

- Highlight names work like nvim highlight groups. The basic names (`Normal`, `NormalFloat`, `Dim`, `Accent`, `Attention`, `Ok`, `Warn`, `Error`, `Info`, `Visual`, `Search`, `CurSearch`, `Yank`) are the base, and the other names (`TreeFolder`, `MdCode`, `AgentBusy`, `TreeCursor`, …) follow them by default. A theme can set only the basic names.
- `[hl]` can also name highlights porchr-ui doesn't know, such as those of a component plugin, as long as the name has the form of a highlight name (`[A-Z][A-Za-z0-9]*`).
- Colors: `#rrggbb`, ANSI names (`red`, `bright-red`, `dark-gray`, …), 0–255, palette names, `none` (the terminal's default color). Styles: `bold` `italic` `underline` `undercurl` (drawn as an underline) `strikethrough` `reverse` `dim` (`false` removes one that came through `link`), and `sp` for the underline color.
- A name you write replaces its default entirely (like nvim's `nvim_set_hl`). A name not in the form of a highlight name, or an unknown color, skips that entry with a warning; a file that can't be read is skipped with a warning.
- If `Normal` has a background, the whole screen is painted with it. Floating windows use `NormalFloat`.
- For each highlight name, the first of these wins: `porchr.hl.set` in a plugin or `init.lua`, the theme file, porchr-ui's default, a plugin's default (`porchr.hl.set(name, { …, default = true })`). So a color you set with `porchr.hl.set` in `init.lua` stays when you switch themes.

Icons: `[ui] icons` names an icon set. `plain` (the default) is built into porchr-ui; `nerd` comes with porchr-code's `theme` plugin (`porchr.icons.set("nerd", { … })`), for a terminal with a Nerd Font. The order is `[ui] icons` > `porchr.opt.icons` > `plain`. A set no plugin defines gives a warning, and porchr-ui uses `plain`.

## Language

`lang = "ko"` (Korean) or `lang = "en"` (English), at the top of the config file. Without it, English. The shell locale (`LANG`, `LC_ALL`) is not read. Only these two exact values; anything else runs in English with a warning.

Follows `lang`:

- the `porchr` CLI: its text and `--help`
- the core: its log and error messages
- porchr-ui: screen text, notifications, the first-run window, desktop notifications, `--help`
- porchr-nvim and porchr-code: key descriptions (the which-key window, the keymap list), group names, the text of porchr-code's windows, their notifications. Plugins read the language with `porchr.lang()`
- the install script (`install.sh`). It reads the same config file; without one it is English
- the titles porchr gives some tool calls in the events (questions, plan approvals, and porchr's own tools), kept in the language of that time; other tools' titles are the tool name and its input

Never follows `lang`:

- Agent output. It is never translated. porchr doesn't change the `LANG` it passes to claude, and Claude answers in whatever language it does
- Text sent to Claude: the MCP instructions, tool descriptions, the porchr tools' results and errors, porchr's frame around mailbox messages and flow reports, the message that continues after a usage limit, and the text porchr sends when you decline a permission request or a question. These are English only
- Homebrew's messages (brew shows them as they are)

When you change it, the core uses the new language about a second after you save, for new text (text already in the records stays). The CLI and the install script use it from their next run, porchr-ui and its plugins from the next porchr-ui start.

## Complete example

`~/.config/porchr/config.toml`:

```toml
# Language of porchr's text: "en" | "ko". Keep it above every [table]
lang = "en"

[claude]
# Permission mode for new sessions. Wins over the first-run answer (porchr setup)
default_permission_mode = "auto"
# Model and effort for new sessions (a value chosen in the session and [[defaults]] below win)
default_model = "sonnet"
default_effort = "high"
# No next-prompt suggestions at the end of a turn
prompt_suggestions = false
# Don't ask claude for session titles (sessions then have no name and show their id)
session_title = false
# Pass this to claude although porchr removes ANTHROPIC*
pass_env = ["ANTHROPIC_BASE_URL"]
# Don't continue when a usage limit resets (without this key, Claude Code's autoContinueAtUsageLimit decides)
auto_continue_at_usage_limit = false

# Model, effort, and permission mode per folder and kind of session ("main", "sub", "flow" = a flow's next step).
# One [[defaults]] per rule: path + kind > kind > path > the parent's > agent only > [claude] default_*
# ~/work/api: opus, and for subs sonnet with medium effort in auto mode
[[defaults]]
agent = "claude"
path = "~/work/api"
model = "opus"

[[defaults]]
agent = "claude"
path = "~/work/api"
kind = "sub"
model = "sonnet"
effort = "medium"
permission_mode = "auto"

# ~/notes: haiku
[[defaults]]
agent = "claude"
path = "~/notes"
model = "haiku"

# Named specs at the top of porchr-ui's model window (only the fields written change)
[[pinned]]
name = "Deep work"
agent = "claude"
model = "opus"
effort = "xhigh"

[[pinned]]
name = "Quick"
agent = "claude"
model = "haiku"
effort = "low"

[ui]
# Without this key, the keymap plugin picked in the first-run window, else the installed porchr-nvim. Writing the list replaces it
# (the screen bundle porchr-code loads either way). The normal controls: plugins = ["porchr-code.keymap"]
plugins = ["porchr-nvim"]
# Turn off one plugin of the screen bundle ("<bundle>.<folder>") or the whole bundle ("porchr-code").
# With porchr-code.theme off, its themes (catppuccin-mocha below too) and the nerd icons go with it
# disable = ["porchr-code.theme"]
# Desktop notification (inside tmux: set -g allow-passthrough on)
notify = "osc9"
# Every session, not only the one on screen
notify_scope = "all"
# What to notify: answer waits and the ends of turns you started (the defaults); also the turns of subs and flow steps
notify_wait = true
notify_turn_end = true
notify_message_turn_end = false
notify_flow_turn_end = false
input = "show"
theme = "catppuccin-mocha"
# Only in a terminal with a Nerd Font
icons = "nerd"
# true: don't paint the theme's background (so the terminal's background opacity shows). "all": floating windows' too
transparent = false
# OSC 8 links in the conversation pane: "auto" (by terminal), "always", "never"
hyperlinks = "auto"
# Plugin images (kitty graphics): "auto" (asks the terminal, or tmux inside tmux), "always", "never"
images = "auto"

[ui.background]
# One image under the whole screen; the tree gets its own; the input box stays clear (the default)
screen = "~/Pictures/bg.png"
tree = "~/Pictures/tree.png"
input = "none"

[canvas]
# Tell Claude when to write canvases and where (.porchr/canvas/ in the main session's folder). false: leave that out
enabled = true
# Canvases a main session keeps up to date: the name is the path below .porchr/canvas/ without .md
keep = [
  { name = "decisions", desc = "what we decided together" },
  { name = "f-1/plan" },
]

[ui_tools]
# Tools for the agent to read the porchr-ui screen (ui_view) and pick where to open a canvas or session (ui_open). false: not given (default true)
enabled = true

[core]
# When the last porchr-ui closes, a core porchr-ui started: "drain" (default) finishes its work, then stops; "stop" stops with porchr-ui; "keep" stays
on_ui_quit = "keep"
# Keep macOS awake while turns run or background tasks are left (default true)
prevent_idle_sleep = true
# With only background tasks left: for this many hours after the last turn (default 3; 0: only during turns; "unlimited")
background_awake_hours = 3

[store]
# Delete compressed raw log chunks last written more than 90 days ago (default: never)
raw_keep_days = 90

[orchestration]
# Don't accept messages sent by other sessions' agents (default "accept")
inbound = "refuse"
# When a sub an agent spawned ends its turn, its last message goes to the main's inbox (false: only session_wait gets it)
notify_parent = true
# How many subs of one main run at once (default 4)
max_running_subs = 2

[flow]
# Ask you when an agent hands off (false: hand off without asking)
gate = true
# With gate = false, how many steps a flow goes without asking (default: the number of steps, or 10; "unlimited" for no limit)
max_steps_without_allow = 6
# A fixed flow template (default: none; steps are named at handoff, or "Step N")
steps = [{ name = "Survey", desc = "Find what exists and write it down." }, { name = "Build" }, { name = "Review" }]
```

`~/.config/porchr/init.lua`:

```lua
porchr.keymap.set("normal", "Q", "agent.cancel", "Stop turn")
porchr.opt.tree_scope = "all"
porchr.opt.normal_after_submit = false
```
