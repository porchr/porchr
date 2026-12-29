English · [한국어](README.ko.md)

# porchr

Run coding-agent CLIs apart from their UI. porchr starts the agent CLI you already use (Claude Code, Grok, Antigravity or Codex) in its headless data mode, keeps every session in a core daemon, and lets any UI connect to it. Close the UI and the agent keeps working; open it again and continue where you were.

![porchr-ui: one session sends a message to another, then window splits and tabs](docs/demo.gif)

*One session sends a message to another, then window splits and tabs (2x speed).*

| Repository | What it is |
|---|---|
| **porchr** (this one) | Core daemon and the `porchr` CLI, the install script |
| [porchr-ui](https://github.com/porchr/porchr-ui) | Terminal UI (`porchr ui`): the drawing engine and plugin platform |
| [porchr-code](https://github.com/porchr/porchr-code) | Default screen bundle, and the normal controls (Claude Code-like, without modes) |
| [porchr-nvim](https://github.com/porchr/porchr-nvim) | Control plugin: nvim/LazyVim-style keys (the default when none is picked) |

**Status: 0.2.0, early.** macOS (arm64, x86_64) is tested; Linux builds from source but is not tested. The install commands below give the [latest release](https://github.com/porchr/porchr/releases); this page can describe a version that isn't out yet.

## Requirements

One of these agent CLIs, installed and logged in. porchr doesn't install them; if the one a session needs is missing, porchr tells you.

| Agent | To log in again | Tested with |
|---|---|---|
| [Claude Code](https://code.claude.com/docs) (`claude`), the default | `porchr login` | 2.1.355 |
| [Grok](https://x.ai/cli) (`grok`) | `porchr login --agent grok` | 1.0.116 |
| [Antigravity CLI](https://antigravity.google/docs/cli/) (`agy`) | `porchr login --agent antigravity` | 1.6.4 |
| [Codex CLI](https://github.com/openai/codex) (`codex`), a trial | `porchr login --agent codex` | 0.180.0, not with a real account |

Permission modes and what porchr can do differ by agent: see [Grok](docs/guide.md#grok), [Antigravity](docs/guide.md#antigravity) and [Codex](docs/guide.md#codex) in the guide. Grok and Antigravity need porchr 0.2.0 or later, Codex a version later than 0.2.0.

## Install

```sh
curl -fsSL https://github.com/porchr/porchr/releases/latest/download/install.sh | sh
```

or with Homebrew:

```sh
brew install porchr/tap/porchr
```

Either one installs porchr, porchr-ui, porchr-nvim, and porchr-code. The install script doesn't touch your shell config, `~/.config`, or your records; if `~/.local/bin` isn't on your `PATH`, it shows the line to add.

- **Upgrade:** `porchr update` (0.2.0 or later) upgrades the way you installed it (or run the install script again, or `brew upgrade porchr`); `porchr update --check` only shows the installed and the latest version. porchr never looks for new versions on its own. A running core is never touched: run `porchr stop` when no turn is running, and the next `porchr ui` starts the new core.
- **Uninstall:** `curl -fsSL …/install.sh | sh -s -- --uninstall`, or `brew uninstall porchr`. Your records (`~/.local/state/porchr`) and settings (`~/.config/porchr`) stay.
- **From source (the only way on Linux):** `curl -fsSL https://github.com/porchr/porchr/releases/latest/download/install.sh | sh -s -- --from-source` (needs cargo and git).

Details: [Install](docs/guide.md#install).

## Quick start

```sh
cd ~/my-project
porchr ui
```

The first time, porchr-ui asks how you want to control it (nvim-style porchr-nvim, or porchr-code's normal controls) and which permission mode new sessions start with (manual, auto, or bypass). Change them later with `porchr setup --keymap <name>` and `porchr setup`.

Then press `n` on the start screen for a new session, type a question in the input box (with porchr-nvim, press `i` first) and press Enter. New sessions run Claude Code; to pick another agent, press `<leader>fA` (porchr-nvim) or `Ctrl+X g` (normal controls), or set `default_agent` in the config file (0.2.0 or later).

- **porchr-nvim:** press `Space` and wait a moment to see the keys, or `<leader>sk` for all of them.
- **Normal controls:** `?` in an empty input box lists the keys, and porchr's own features are under `Ctrl+X`.

Closing porchr-ui doesn't stop the agents: the core finishes the work in progress, then a core porchr-ui started stops by itself ([`[core] on_ui_quit`](docs/config.md#core)). `porchr stop` stops it now.

The same sessions from the shell:

```sh
id=$(porchr new --cwd ~/my-project)
porchr prompt "$id" --wait "Summarize the README"   # shows the turn until it ends
porchr ls                                            # sessions in tree order
porchr ui "$id"                                      # open it in porchr-ui
porchr search "release notes" --here                 # search sessions under this folder
```

`porchr --help` lists every command.

## Settings

The config file is `~/.config/porchr/config.toml` (porchr only reads it, never writes it):

```toml
lang = "en"                          # "en" or "ko". Without it, English
# default_agent = "grok"             # agent of new sessions, instead of Claude Code. Only 0.2.0 or later: 0.1.x can't read a file with it

[claude]
default_permission_mode = "auto"     # wins over the first-run answer
default_model = "opus"               # used when the session doesn't pick one

[ui]
theme = "catppuccin-mocha"           # terminal (default) · catppuccin-mocha · catppuccin-latte
```

All keys: [docs/config.md](docs/config.md). Keys and options of porchr-ui go in `~/.config/porchr/init.lua`. Lines worth adding to your terminal and tmux config: [porchr-ui "Recommended settings at a glance"](https://github.com/porchr/porchr-ui/blob/main/docs/guide.md#recommended-settings-at-a-glance).

## More

- [Full guide](docs/guide.md): what the core does, what porchr adds to claude's input and touches in its output, sessions, subs, flows, canvases, Grok, Antigravity and Codex
- [Configuration](docs/config.md) · [Troubleshooting](docs/troubleshooting.md) · [Session states](docs/session-states.md)
- Development: [README.dev.md](README.dev.md) (in Korean), [CONTRIBUTING.md](CONTRIBUTING.md), [SECURITY.md](SECURITY.md)

## License

[Apache-2.0](LICENSE). The name: [TRADEMARKS.md](TRADEMARKS.md).
