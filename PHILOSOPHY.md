English · [한국어](PHILOSOPHY.ko.md)

# porchr philosophy

> Decided on 2026-11-05. Item 1 was written by porchr's author in their own words; the Korean text ([PHILOSOPHY.ko.md](PHILOSOPHY.ko.md)) is the original and this is a translation. Designs and code are checked against these ten points first. The rules that enforce 1–3 in code are in [ADR-0023](docs/adr/0023-agent-io-as-is.md) (design records are in Korean).

1. **porchr is only a tool that gives a better UI and orchestrates between agent CLIs.** It makes no edit of any kind to the output messages of an agent CLI (the LLM model), and it must show all output to the user.
   - The only thing that may change about an agent CLI's messages is the UI: how a message is presented.
2. **The exceptions where porchr touches anything are a closed list ([ADR-0023](docs/adr/0023-agent-io-as-is.md)).** The original is always kept, and there is always a way to see the original text in full.
3. **The user can check what porchr adds to an agent's input (arguments, instruction text, environment variables it removes).**
4. **Problems in an agent's output belong to that agent CLI.** porchr does not fix them.
5. **Problems caused by third-party plugins (worse readability, re-trimming what is shown, and so on) are outside porchr's responsibility.** They are between the plugin's author and its users. porchr is responsible for the core, porchr-ui, and the default plugin that porchr installs.
6. **porchr does not become an agent.** It drives the agent CLIs the user already uses, as they are, through each CLI's official interface, and it is not tied to any one company.
7. **porchr does not stand between users and agent companies.** Login, billing, and credentials are handled by each CLI in its own way.
8. **porchr never approves on the user's behalf and never turns on permission bypass by itself.** A status display is not an approval. auto and bypass are turned on only when the user picks them (the first-run choice, the config file, a launch argument, a choice in the session). The only exception is porchr's own board tools (ADR-0020).
9. **porchr does not rewrite the user's or the agent's config files (`~/.config/porchr`, `~/.claude`, etc.).** Values the user picks in porchr (the permission mode, etc.) are passed only as launch arguments to the agents porchr starts. So an agent started directly in a terminal runs with its own settings. Which value wins follows [ADR-0022](docs/adr/0022-defaults-and-user-layers.md).
10. **Every UI is just one client of the core.**
    1. **The core holds the features and the facts.** Agent runs, sessions, the conversation record (the original), the context board, and answers to permission requests and questions live in the core. With every UI closed, agents keep running and the record stays.
    2. **No UI is special.** porchr-ui, `porchr attach`, `porchr board`, `porchr mcp` (the way Claude writes to the board), and any UI to come all connect over the same protocol with the same standing. There is no back door for the default UI only.
    3. **How things are split.** What several UIs must see together (sessions, records, the board, answers) lives in the core. What only means something on one screen (the cursor, folded blocks, marks, search highlights, the theme picked in that run) lives in the UI.
    4. **A UI cannot change the original.** UIs and plugins decide only how things look. There is one copy of the original, in the core, so every UI reaches the same original text (1 and 5).
    5. **The protocol only grows.** Fields, methods, and event kinds can be added; existing ones are never removed or given a new meaning. A receiver keeps working while ignoring what it doesn't know. If something must break, the protocol version goes up, and a UI that doesn't match says so ([ADR-0012](docs/adr/0012-core-ui-protocol.md)).

> `porchr attach` in 10.2 comes with native mode, after 0.1.0 ([README.md](README.md) "Not yet").
