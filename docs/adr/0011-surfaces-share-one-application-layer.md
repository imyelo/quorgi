# Surfaces share one application layer

M2 adds two surfaces that are not the CLI: an MCP stdio server answering
`list_accounts` / `get_usage` / `refresh_usage`, and an ESM wrapper that shells out to
the CLI's JSON. PRD §4.1 already draws the layers — 载体 → 对外契约 → 核心 → 适配器 —
and the MCP server is meant to sit in the contract layer as an in-process caller.

It could not. Every use case lived in `crates/cli`, which is a binary-only crate:
`App::open`'s predecessor (`environment()`), the refresh loop, the per-account policy
lookup, the credential-then-fetch attempt, and the join between an account and its
snapshot were all `pub(crate)`. A second surface had two options: copy roughly four
hundred lines of orchestration, or spawn the CLI per tool call. The first duplicates
the rules that decide when a request may happen; the second is what the ESM wrapper
already is, and it makes an in-process stdio server pay a process per call.

The duplication had already begun inside the CLI: the "enabled accounts → snapshots →
entry with its TTL" join existed five times (`tabbar_line`, `preview`,
`ledger_for_terminal`, `draw_streamed`, and twice in the pane), the configuration was
loaded six ways, and two places wired the coordinator independently.

## Decision

`quorgi` sits between `quorgi-core` and every surface. It owns the use cases and
the values they return:

- `App::open` / `App::from_paths` — read the configuration, prepare the stores;
- `App::accounts` — the account a command named, or every enabled one;
- `App::snapshots` / `App::entries` / `App::entry` — the one join, with each account's
  TTL already resolved;
- `App::query` — the per-account refresh loop, with a callback per landed account;
- `App::pending_refreshes` — which accounts a surface should ask for, lock included;
- `Entry`, `Report`, `Error`, `StartupProblem` — the shapes a surface words for itself.

The dependency direction is the layering: `providers → core`, `app → core + providers`,
`cli` and any future `mcp → app`. Three rules follow from it:

1. `core` never prints, never exits, and never spawns quorgi itself; it returns values
   and strings.
2. `app` never touches stdout, a terminal, argv or an exit code. It reads configuration,
   resolves credentials, takes the lock, fetches, stores and returns.
3. A surface only parses input, calls `app`, and draws the answer in its own shape.

Starting a refresh out of band is a surface's decision, not a use case: `core::trigger`
keeps the pure `pending` predicate, and the CLI keeps the spawn — including its
`current_exe()` and its own process group — because an MCP server is not the CLI and
must not inherit its argv.

Scope: `doctor`, `accounts add` and `auth login` stay in the CLI. MCP v1 does not call
them, and moving them now would turn this refactor into a rewrite of everything the
binary does. They move if and when a second surface needs them.

## Consequences

- An MCP tool answers from the same code path as `get`, so the two cannot disagree
  about freshness, backoff or what a snapshot means.
- A new surface costs a thin adapter, not a copy of the rules.
- The CLI becomes argv, drawing and exit codes — the streaming redraw and the pane keep
  their ANSI bytes, but they no longer re-read configuration or re-derive TTLs.
- `quorgi` is the obvious place to add "just one more helper". Rules 1–3 and the
  scope paragraph above are what keep it from becoming the crate that does everything.
- `StartupProblem` moves with the use cases: the tab bar, the pane and an MCP server all
  have to say why quorgi could not start, and three copies of that sentence would drift.
