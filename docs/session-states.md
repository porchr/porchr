English · [한국어](session-states.ko.md)

# Session states

A porchr session is always in one of four states (`SessionInfo.state`, what the tree, the status line and `porchr ls` show). This page draws what changes the state and how. The source is the core's state table (`crates/porchr-core/src/domain/state.rs`); a session's state changes only through that table.

| State | Name | What |
|---|---|---|
| Idle | `idle` | Between turns. The agent process is up and waiting for the next message, or it has not been started yet (a new session) |
| Running | `running` | A turn is running (the agent is working) |
| Awaiting | `awaiting_permission` | The turn waits for a person's answer (a permission request, the agent's question, a flow handoff gate) |
| Exited | `exited` | There is no process. The next message starts it again, resuming the conversation |

## Diagram

```mermaid
stateDiagram-v2
    direction LR
    [*] --> idle: session created (no process yet)
    idle --> running: a turn opened
    exited --> running: a turn opened (started again, resuming)
    running --> awaiting_permission: the agent asked
    awaiting_permission --> running: all answered (or withdrawn)
    running --> idle: the turn ended
    awaiting_permission --> idle: the turn ended
    running --> idle: a message could not be sent
    exited --> idle: started without a message
    idle --> exited: the process ended
    running --> exited: the process ended
    awaiting_permission --> exited: the process ended
```

- **What opens a turn:** your message, a mailbox message from another session, the first message of a flow's next step, automatic continuation after a usage limit resets, and a turn the agent opens by itself (for example when a background task finishes)
- **When "the turn ended" is not idle yet:** while porchr waits for the answer to a stopped-turn rewind or to an agent spec change, idle waits until that answer (the state stays as it is meanwhile). When the answer comes, the session becomes idle
- **Idle and exited:** both are between turns and both take a message. The difference is the process: idle usually sends to the running process right away. An idle session without a process is a new session not started yet, or the previous session at a `/clear` whose conversation was not saved: the next message starts a new process. Exited starts the process again first, resuming the conversation
- **When the core starts again:** the previous core's processes ended with it, so a session that was ever started and was idle, running or awaiting becomes exited (a new session never started stays idle). A turn that was running is recorded as ended with `core_restarted`

## Table

Current state × what happened → next state. "—" means unchanged (a change to the same state records no event).

| What happened | Idle | Running | Awaiting | Exited |
|---|---|---|---|---|
| A turn opened | Running | Running | Running | Running |
| The agent asked | Awaiting | Awaiting | Awaiting | Awaiting |
| All answered (or withdrawn) | — | — | Running | — |
| The turn ended (idle not held) | Idle | Idle | Idle | Idle |
| The turn ended (waiting for a rewind or spec answer) | — | — | — | — |
| A held idle's wait ended (no other wait) | — | Idle | Idle | — |
| A held idle's wait ended (another wait remains) | — | — | — | — |
| The agent opened a new turn while a rewind answer was awaited | Idle | Idle | Idle | Idle |
| A message could not be sent | Idle | Idle | Idle | Idle |
| No process (it ended, or could not be started) | Exited | Exited | Exited | Exited |
| Started without a message (permission mode change, adopt) | — | — | — | Idle |
| Took over the previous session's process at `/clear` (new session) | Idle | Idle | Idle | Idle |
| Handed the process over at `/clear`, the conversation was saved (previous session) | Exited | Exited | Exited | Exited |
| Handed the process over at `/clear`, the conversation was not saved (previous session) | Idle | Idle | Idle | Idle |
| The core started again (a session that was ever started) | Exited | Exited | Exited | — |

When the agent asks outside a turn, a turn is opened first. The gate porchr raises for a flow handoff is raised only inside a turn.

## Not states

These are not in the state field but are read together with it.

- **Deleting** (`SessionInfo.deleting`): the session was asked to be deleted. Its state stays as it is, and it takes no prompt, message, adopt, fork, permission mode change or sub spawn (`SESSION_DELETING`). When deletion finishes it leaves the list (`sessions.removed`); if it fails, the mark is cleared (`sessions.delete_failed`)
- **Idle with background work left:** the turn ended but background tasks the agent started (background commands, subagents) are still running. The state is idle, and the task list is in `backgroundTasks` of the `session_state` event. When a task finishes, the agent may open a turn by itself (idle → running). Showing this idle apart is [#56](https://github.com/cocozzang/porchr/issues/56)
- **A flow step:** which step of a flow a session is (`SessionInfo.flowId`, `flowStep`) is separate from its state. While a handoff waits for you, the session is awaiting

## When you change the table

State changes come from `next` in `domain/state.rs` and the table in its module comment. When you change the table, update this page and its Korean version too.
