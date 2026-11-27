<div align="center">

<img src="https://raw.githubusercontent.com/imyelo/quorgi/main/assets/quorgi-logo.svg" width="120" alt="Quorgi logo" />

# quorgi

**How much of each AI subscription is left, when it resets, and what prepaid balance remains — one line in a tab bar, a popup panel, or JSON for scripts.**

A local-first Rust CLI over the credentials your other tools already store.
Nine providers, one snapshot per account, no daemon and no account to create.

```text
CX 57% · GLM 81%
```

</div>

## Why?

Every AI subscription keeps the number somewhere else: a settings page here, a chat widget there, a percentage in one console and a balance in another. Checking all of them is enough work that most people only look after a limit has been hit.

quorgi reads the credential each tool already has, asks the provider what is left, and stores the answer as one snapshot per account in your own cache directory. Every surface reads that snapshot, so one answer on disk serves all of them.

## What it does

- **Shows the number that matters, in one line.** `quorgi tabbar` prints `CX 57% · GLM 81%` and never waits for the network.
- **Serves every surface from the same snapshot.** The tab bar, the popup, `quorgi get`, `quorgi get --json` and an MCP tool cannot disagree about what an account holds.
- **Speaks to an agent host.** `quorgi mcp` serves the same use cases to a model context protocol host over stdio: three tools, the same documents, the same request coordination.
- **Speaks to a JavaScript host.** The `quorgi` npm package runs the CLI and returns its JSON typed, so an extension or a plugin reads the same snapshot as every other surface.
- **Keeps no scheduler outside a surface.** A refresh is an action taken by something visible: a person opens the popup, a tab bar or an open pane notices stale data, a script runs `refresh`. Nothing else decides when to refresh.
- **Arbitrates requests across surfaces.** One lock per account, a provider-specific minimum interval and a failure backoff live in shared state, so two terminals do not spend two requests on one account.
- **Treats failure as data.** An expired login shows `auth!` beside the last known numbers and how old they are. A rate-limited provider keeps its previous snapshot.
- **Never writes another tool's credential.** Files and keychain entries are read-only. The one exception is a credential quorgi obtained itself, and even that is never refreshed.
- **Redacts before anything leaves the process.** Tokens, JWTs, cookies, API keys and email addresses are rewritten in errors, logs and `--json`, including whatever a provider echoes back.

## Install

Requires Rust 1.99 or newer.

```bash
cargo install quorgi-cli
```

That puts `quorgi` on `PATH`; `cargo install --path crates/cli` does the same from a checkout.

## Quick start

```bash
quorgi accounts discover
# codex: supported
#   /Users/you/.codex/auth.json  credential file /Users/you/.codex/auth.json  id codex  new

quorgi accounts add --id codex --provider codex --label Codex --credential-kind file \
  --credential-name /Users/you/.codex/auth.json

quorgi get
```

`discover` only reports what it can see; it creates nothing. An account exists once `accounts add` writes it to `config.toml` (or you write it yourself, see [Configuration](#configuration)).

`get` refreshes stale and never-refreshed accounts, then draws the 64-cell ledger:

```text
PROVIDER     ACCOUNT       WINDOW         LEFT  TIME           S
----------------------------------------------------------------
Codex        Codex         5-hour          57%  resets 1h48m
                           weekly          29%  resets 3d1h
             resets  2 cards · expires 11-28
             plan plus
Z.ai         GLM           5-hour          81%  resets 4h41m
                           7-day           78%  resets 3d1h
             plan lite
NewAPI       Relay         balance       $64.99
             no windows reported

updated 53s ago
```

The corgi above the ledger is the logo in half blocks, in the logo's own colours, its paws on the table's top rule and one line of air above its ears. It is a signature, not data: it needs a colour terminal at least 22 columns wide and 12 rows tall, a terminal that says no to colour or has less room gets the ledger alone, and the ledger never moves to make room for it.

When `get` or `refresh` streams its frames in such a terminal, and when the popup opens, the corgi comes up over the ledger the way a dog comes up over a table edge: the paws hook over first, the left a beat before the right, it hangs there for a moment, and then the head pops up between them in one go, a line higher than it rests, with the ears still flat from the rush; the head drops onto the edge and the ears whip up past their resting height — five frames in three tenths of a second, each replacing the one before it in place. The stream's corgi blinks once after arriving and then holds still while the accounts come in. The popup's keeps living there, on no schedule you could learn: it sits still for half a minute to a minute and a half at a time, then does one thing — about half the time a blink, otherwise an ear perks or a paw steps, left or right as it comes, and one blink in four is a double — each over in less than half a second, so the corgi reads as still until the corner of your eye catches it. The pane wakes for each change of pose rather than on its quarter-second redraw, so a blink that lasts an eighth of a second is still drawn in full. The scrollback still keeps exactly one frame, and the ledger below stands still through all of it: entrance and idle alike happen inside the banner's own height, and the line of air above the corgi is blank again the moment it is still.

One row per window. The lines under an account carry its plan and reset cards, the rightmost column marks an account with a state to report (`*`), and the footer says how old the oldest snapshot is. On a pipe the same data prints one window per line as `label  window  percent  countdown`, with no frame and no colour.

An agent host can ask the same questions: see [MCP](#mcp).

## Put it in a tab bar

quorgi ships a Herdr surface: a tab bar entry, a popup panel and a keybinding to open it.

```bash
quorgi setup          # print what would be written
quorgi setup --apply  # write it
```

`setup` writes the tab bar command into Herdr's `config.toml`, generates the plugin manifest under `<config dir>/herdr-plugin/`, links the plugin and rebinds the popup key. It is idempotent and keeps a backup of every file it touches. Herdr reloads `config.toml` on its own; a manifest change needs a server restart, and `setup` says so when it wrote one. The generated manifest targets Herdr 0.9.5 or newer.

```bash
quorgi tabbar   # the line Herdr splices into the tab slot
quorgi pane     # the popup body; falls back to the text ledger on a pipe
quorgi open     # ask Herdr to open the popup at the height its data needs
```

The popup draws the same corgi above the same ledger, and asks Herdr for the rows it takes: the height `open` measures is the frame `pane` will draw, banner included, so the accounts lose nothing to the mascot. The corgi comes over the edge when the popup opens and then lives there — blinking, perking an ear, stepping a paw — and no pose it strikes changes the banner's height, so the measured frame is the frame it draws.

## Commands

| Command | What it does | Network |
| --- | --- | --- |
| `quorgi get [<account>] [--cached-only] [--json] [--verbose]` | Refresh stale accounts, then print snapshots. `--cached-only` reads files only. | Refreshes unless `--cached-only` |
| `quorgi refresh [<account>] [--json]` | Refresh explicitly and write snapshots. | Unless a successful attempt is still inside the minimum interval |
| `quorgi tabbar` | Print the one-line summary. Starts a detached refresh when data is stale; never waits for it. | Only that detached refresh |
| `quorgi pane` | Draw the popup body in a terminal, refreshing rows that age while it stays open. | One behind the first frame, then stale rows as they age |
| `quorgi open` | Open the Herdr popup, measured to fit the accounts on disk. | No |
| `quorgi accounts list [--json]` | List declared accounts in declaration order. | No |
| `quorgi accounts add …` | Write one account to `config.toml`. | No |
| `quorgi accounts discover [--json]` | Report credentials already on this machine. Creates nothing. | Local sources only |
| `quorgi auth login <account> [--timeout <secs>]` | Run a provider's device flow and store a managed credential. | Yes |
| `quorgi setup [--apply]` | Print or write the Herdr setup. | No |
| `quorgi doctor [--json]` | Diagnose files, config, credentials and state without opening a socket. | No |
| `quorgi mcp [--verbose]` | Serve the same use cases to an MCP host over stdio: three tools, one process. | When a tool call refreshes |

Exit codes: `get` exits 0 even when accounts fail — the failure is in the snapshot. `refresh` exits 1 when any account failed, so it works as a health check. A hard error — invalid config, unknown account id, unwritable data directory — exits 2, and so does a wrong invocation. `mcp` exits 0 when its stdin closes, and 2 when it can no longer write to stdout.

## Configuration

One hand-written file, read and never rewritten except by `accounts add`:

| Scope | Path |
| --- | --- |
| Default | `$XDG_CONFIG_HOME/quorgi/config.toml`, else `~/.config/quorgi/config.toml` |
| Everything at once | `QUORGI_HOME` replaces the config, cache and state roots |

```toml
[[accounts]]
id = "codex-work"
provider = "codex"
label = "Codex"
credential = { kind = "file", name = "/Users/you/.codex/auth.json" }

[[accounts]]
id = "glm"
provider = "zai"
label = "GLM"
credential = { kind = "env", name = "ZAI_API_KEY" }

[[accounts]]
id = "relay"
provider = "newapi"
label = "Relay"
credential = { kind = "secret", name = "relay" }
options = { base_url = "https://relay.example.com", mode = "account" }

[tabbar]
accounts = ["codex-work", "glm"]
default_format = "{short} {lefts[0]}"

[tabbar.formats]
relay = "{short} {balance}"

[display]
currency = "CNY"
rate = { USD = 7.1 }

[pane]
height = 14
```

### Accounts

| Field | Required | Default | Meaning |
| --- | --- | --- | --- |
| `id` | yes | — | Stable slug, also the snapshot file name. |
| `provider` | yes | — | One id from [Providers](#providers). |
| `label` | no | the id | Display name. Order in the file is output order. |
| `enabled` | no | `true` | `false` keeps the account configured but out of every surface. |
| `credential` | no | `{ kind = "none" }` | Where the secret is read from. |
| `options` | no | — | Provider settings: `base_url`, `mode`, `user_id`, `upstream`. |

### Credentials

| `kind` | Reads from | quorgi writes it? |
| --- | --- | --- |
| `env` | An environment variable named by `name`. | No |
| `secret` | A flat `name = "token"` table in `<config dir>/secrets.toml`, which you write and keep at mode `0600`. | No |
| `file` | The absolute path in `name`, such as another tool's `auth.json`. | No |
| `keychain` | An OS keychain item named `service/account`, such as `qianwen-cli/cli_credentials`. | No |
| `managed` | `<config dir>/credentials/<name>.json`, written by `quorgi auth login`. | Yes |

A managed credential is written once and never refreshed, so expiry means an explicit `quorgi auth login <account>`. Only qianwen has a login flow in this build.

A `file` path is used as written: `~` is not expanded, so write the absolute path that `accounts discover` reports.

### Tab bar

| Key | Default | Meaning |
| --- | --- | --- |
| `accounts` | every enabled account | Which accounts to show, in this order. |
| `default_format` | `{short} {lefts[0]}` | Template for each account. |
| `formats` | — | One template per account id, read from `[tabbar.formats]`. |
| `max_accounts` | `2` | How many accounts the line may show. |
| `budget_cells` | `32` | The widest line, in display columns. |
| `show_stale` | `true` | Mark a stale snapshot with `~`. |
| `trigger_refresh` | `true` | Start the detached refresh when data is stale; `false` makes the command a pure read. |

Template tokens:

| Token | Prints |
| --- | --- |
| `{short}` | Short product name: `CX`, `DS`, else derived from the label. |
| `{account}`, `{provider}` | The label, the provider id. |
| `{lefts}`, `{useds}` | Every window's remaining or used percentage, in the order the provider reported them, with no separator: `57%29%`. |
| `{lefts[i]}`, `{useds[i]}` | One window's percentage by position, counted from zero in provider order. Out of range prints nothing. |
| `{bars}`, `{bars[i]}` | Every window as a column of height = percent left, butted together; `{bars[i]}` one such column. |
| `{balance}` | The prepaid balance, in its own unit. |
| `{left}` | Time to the nearest reset, such as `1h48m`. |
| `{reset}` | The older name of `{left}`, kept for templates written before it; prints the same countdown. |
| `{plan}`, `{stale}` | Plan name, staleness mark. |
| `{meter}` | `{bars}` where the account reports windows, the balance where it reports only money. It is text, so filters that read a number do not apply to it. |

An index counts the windows that report a value, in provider order — never primary first. A token whose account has no value (no windows, no reset, no single balance) prints nothing, never a placeholder.

#### Filters

A token may pipe filters, `{token | filter}`: the token resolves to a number and the filters compare and reshape it, and the text is chosen once, at the end. Filters run left to right, and each reads its value in its own unit — `lte 40` on a percentage is forty points, on `{left}` forty seconds, on `{balance}` an amount of money.

| Filter | Reads | Does |
| --- | --- | --- |
| `join "<sep>"` | an array (`{lefts}`, `{useds}`, `{bars}`) | Prints every item in its own unit, joined by the separator between the quotes — no escape sequences. Runs of spaces collapse like the rest of the line. `{lefts \| join ","}` → `57%,29%`. |
| `minimum`, `maximum` | an array | Keeps its smallest or largest value. |
| `lt N`, `lte N`, `gt N`, `gte N`, `eq N`, `ne N` | a number | Keeps the value while the comparison holds, prints nothing otherwise. `eq` and `ne` compare exactly. |
| `strip currency_symbol` | a money amount | Prints the same amount without its currency's sign: `$12.40` → `12.40`. A currency with no sign keeps its code. |
| `round N`, `floor N`, `ceil N` | a percent or money amount, or an array of them | Prints at `N` decimals (`round` is nearest, ties away from zero); the last rounding filter wins. `N` is a whole number up to 9. |

A token this build does not know, an unknown filter, a missing or malformed argument, and a filter applied to a value it cannot read (such as `join` on `{left}`) keep their braces unchanged, so a typo stays visible in the line.

Herdr drops a line longer than 80 cells, so the renderer degrades in a fixed order instead of clipping: labels become short names, then percent signs go, then the lowest-priority accounts fold behind `…`, then only the short name and its percentage survive.

### Display

| Key | Default | Meaning |
| --- | --- | --- |
| `currency` | the provider's own | Target currency for every balance. |
| `rate` | — | How many units of `currency` one unit of the key buys. Rates are yours; nothing is requested. |

### Pane

| Key | Default | Meaning |
| --- | --- | --- |
| `width` | `84` | Cells or a percentage such as `"80%"`. |
| `height` | measured | Cells or a percentage. Absent means `open` measures the accounts on disk. |
| `key` | `prefix+i` | The Herdr key that opens the popup. |

### Providers

| Key | Applies to |
| --- | --- |
| `min_interval_secs` | The shortest gap between two refreshes of one account. |
| `ttl_secs` | How old a snapshot may be before a surface treats it as stale. |

Overrides are written per provider and cover every account of it:

```toml
[providers.zai]
min_interval_secs = 120
ttl_secs = 600
```

### Precondition

An optional gate in front of every refresh: the query runs only when the
machine's public IP is one of the configured addresses, so subscriptions are
not queried from networks you do not trust.

```toml
[precondition.public_ip]
expect = "203.0.113.7"                    # one address, or a list
# expect = ["203.0.113.7", "2001:db8::1"]
# endpoint = "https://your-mirror.example/ip"  # replace the default echo endpoints
```

The endpoint must answer with the bare address as plain text — one address,
nothing around it. Endpoints that wrap the address in JSON or another format
(such as postman-echo) are not supported and fail with a preview of what
they did answer; the built-in endpoints are all plain text.

A refresh stopped this way is *held*, not failed: no provider request is
made, the last numbers stay with their age, the account shows a `hold!`
marker with the reason, and `quorgi refresh` exits non-zero. When the
address matches again, the next due refresh simply runs. If no echo
endpoint can be reached, the check fails closed — the query is held with
`public IP unknown`.

## Providers

| id | Reads | Credential | Discovery |
| --- | --- | --- | --- |
| `codex` | Codex CLI plan usage: the 5-hour and weekly windows, plan name, credit balance, reset cards. | `file` pointing at `auth.json` | `$CODEX_HOME`, then `~/.codex` |
| `zai` | Z.ai GLM coding plan: 5-hour and weekly windows, reset cards, account money. | API key | — |
| `opencode-go` | OpenCode Go subscription: rolling, weekly and monthly windows. | Bearer token | — |
| `minimax` | MiniMax token plan windows; international host first, domestic host as a single fallback. | API key | — |
| `newapi` | One self-hosted NewAPI site: account balance, or one key's quota as an allowance window. | Account token or API key, with `mode` | — |
| `magpie` | One upstream selected from a local [magpie](https://github.com/yetone/magpie) service. | None | The running service's upstream list |
| `qianwen` | Qianwen Token Plan windows and pay-as-you-go balance, through the official CLI's console session. | `keychain` or `managed` | `~/.qianwen` |
| `deepseek` | DeepSeek prepaid balance, per currency. No windows. | API key | — |
| `pen` | pen.dev plan allowances for the personal organization: image generations, agent days, the hosted-model credit, and the plan name. | `file` pointing at a pen.dev session file | `~/.pencil` |
| `antigravity` | Antigravity plan windows for the Gemini and third-party model families: the 5-hour and weekly limits, and the plan name. | `keychain` (`gemini/antigravity`) | `~/.gemini/antigravity-cli` |

Every provider accepts `options.base_url` for a mirror or a relay; `newapi` requires it, because it has no default host. `newapi` also takes `mode = "account" | "token"` and an optional `user_id`; `magpie` takes `upstream = "<provider>/<kind>"`.

## What a refresh is

```
quorgi tabbar ─┐
quorgi get    ─┼─▶ coordinator ──▶ adapter ──▶ provider API
quorgi pane   ─┘        │                          │
                        ▼                          ▼
                 state (lock, interval,      normalized observation
                 backoff, last attempt)            │
                                                   ▼
                                  cache/snapshots/<account>.json
                                                   │
                            every surface reads ───┘
```

One refresh is one coordinated attempt at one account. It may issue several provider requests — `zai` asks for quota, then reset cards, then balance — and it counts as one unit for locking, the minimum interval and backoff.

| Rule | Behaviour |
| --- | --- |
| Lock | One file lock per account. A second refresh waits up to 8 seconds, then reports that another holder is running. |
| Minimum interval | A refresh inside the provider's interval serves the stored snapshot instead of asking again. |
| Backoff | Failures grow the wait for implicit refreshes. An explicit `refresh` ignores backoff, but not the interval after a success. |
| Isolation | One account's lock or backoff never delays another account's refresh. |

## JSON

`--json` prints one envelope. `schema_version` only grows; consumers can reject what they do not know.

```json
{
  "schema_version": 4,
  "accounts": [
    {
      "account": "codex-work",
      "provider": "codex",
      "status": "ok",
      "plan": "plus",
      "unlimited": false,
      "windows": [
        {
          "id": "5h",
          "name": "5-hour",
          "primary": true,
          "kind": "recurring",
          "duration_secs": 18000,
          "anchor": "rolling",
          "starts_at": null,
          "resets_at": "2026-11-16T23:34:13Z",
          "expires_at": null,
          "used": null,
          "limit": null,
          "remaining": null,
          "used_percent": 43.0,
          "remaining_percent": 57.0
        }
      ],
      "balances": [],
      "reset_cards": { "count": 2, "cards": null },
      "observed_at": "2026-11-16T21:44:28Z",
      "source_time": null,
      "age_secs": 86,
      "stale": false,
      "error": null
    }
  ]
}
```

One account and one window are shown; a real envelope holds every enabled account and every window the provider reported.

`status` is one of `ok`, `unauthenticated`, `rate_limited`, `unavailable`, `misconfigured`, `held`. `age_secs` and `stale` are derived at print time from `observed_at` and the provider's freshness target; a snapshot stores what the provider said plus the outcome of the attempt. Timestamps are ISO-8601 UTC.

## MCP

`quorgi mcp` is an MCP server over stdio for any host that launches one: an agent, an editor, a CLI. It speaks the protocol revisions up to `2025-11-25`, which open with `initialize`, and `2026-07-28`, which carries the version in every request, so a host from either era connects.

### Try it

```bash
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' | quorgi mcp
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_usage"}}' | quorgi mcp
```

Each command prints one line, the answer to its request. The second one is a real `get`: it refreshes what is due and answers with the envelope in `structuredContent` and, as text, in the first `content` block. The server asks for no handshake first, and it exits when its stdin closes.

### Add it to a host

Name the binary by its absolute path — `$(command -v quorgi)` prints it — because a host does not always share your shell's `PATH`.

| Host | Command |
| --- | --- |
| Claude Code | `claude mcp add quorgi -- "$(command -v quorgi)" mcp` |
| Codex | `codex mcp add quorgi -- "$(command -v quorgi)" mcp` |
| OpenCode | `opencode mcp add quorgi -- "$(command -v quorgi)" mcp` |

OpenCode writes the project's configuration unless you add `--global`.

A host that reads an `mcpServers` file instead, such as Claude Code's `.mcp.json` or Cursor's `~/.cursor/mcp.json`, takes the same entry:

```json
{
  "mcpServers": {
    "quorgi": { "type": "stdio", "command": "/absolute/path/to/quorgi", "args": ["mcp"] }
  }
}
```

Each host decides what environment the server gets, and several pass little of their own, so a `QUORGI_HOME` exported in a shell is not guaranteed to reach it. When the accounts live outside the default location, pass it along:

```bash
claude mcp add quorgi -e QUORGI_HOME=/path/to/home -- "$(command -v quorgi)" mcp
codex mcp add --env QUORGI_HOME=/path/to/home quorgi -- "$(command -v quorgi)" mcp
opencode mcp add quorgi --env QUORGI_HOME=/path/to/home -- "$(command -v quorgi)" mcp
```

In a file it is `"env": {"QUORGI_HOME": "/path/to/home"}` inside the entry.

Everything else comes from the files the CLI reads, and the server shares their snapshots and their request coordination: a refresh either of them made, the other reuses. The configuration is read on every call, so an edited `config.toml` applies without restarting the server.

### The tools

| Tool | Argument | Answers with |
| --- | --- | --- |
| `list_accounts` | none | What `accounts list --json` prints |
| `get_usage` | `account`, optional | What `get [<account>] --json` prints |
| `refresh_usage` | `account`, optional | What `refresh [<account>] --json` prints |

`account` is an id as `list_accounts` reports it; left out, every enabled account is asked.

### When a call goes wrong

| The result says | It means | What to do |
| --- | --- | --- |
| `isError: true`, an account is `unauthenticated` | That account's login expired. The snapshot is still in the result. | Sign in again with the tool that owns the credential, or run `quorgi auth login <account>` for a managed one. |
| `isError: true`, an account is `held` | A configured precondition did not match, so the refresh was not sent. | Ask from a network the precondition trusts, or change `expect`. |
| `Unknown tool`, or `unknown argument` | The call named something the server does not have. | `tools/list` gives the names and each tool's one argument. |
| The host could not start the server | `command` does not name the binary. | Give the absolute path. |

Only `refresh_usage` reports a failed account this way: `get_usage` answers with the envelope and leaves the status in it, as `quorgi get` does. `--verbose` puts the CLI's diagnostics on stderr; stdout carries protocol messages only.

## ESM

`quorgi` on npm is a thin typed wrapper for a JavaScript host: an editor extension, a plugin, a bundle. It runs the CLI, reads the JSON it prints, and adds nothing else — no cache, no retry, no timeout of its own — so a host cannot disagree with the CLI about what an account holds.

`npm install quorgi` gives a JavaScript host the same snapshot. [packages/esm/README.md](packages/esm/README.md) has the install steps, the options and the errors.

```ts
import { getUsage } from "quorgi";

const { accounts } = await getUsage(); // what `quorgi get --json` prints
const stored = await getUsage({ cachedOnly: true }); // stored snapshots only: no request
```

A failed account is not a rejected promise: it is in the envelope with its `status` and `error`, as the CLI prints it. Only the wrapper's own failures reject, each a `QuorgiError` with a `code`.

## Files

| Path | Holds |
| --- | --- |
| `<config dir>/config.toml` | Accounts and settings. Hand-written. |
| `<config dir>/secrets.toml` | Credentials of `kind = "secret"`, mode `0600`. |
| `<config dir>/credentials/` | Managed credentials written by `auth login`. |
| `<cache dir>/snapshots/<id>.json` | One snapshot per account, replaced atomically. |
| `<state dir>/state.json` | Last attempt, backoff level and freshness per account. |
| `<state dir>/locks/<id>.lock` | One coordination lock per account. |

## What it does not do

- No history or charts. A snapshot is the latest answer, not a time series.
- No web UI, no metrics endpoint, no push notifications.
- No credential refresh. An expired login stays expired until you refresh it with the tool that owns it, or with `quorgi auth login` for a managed credential.
- No background refresh loop of its own. If no surface runs, nothing is refreshed, and snapshots simply age.
- No cross-machine sync. The files live where `QUORGI_HOME` or XDG puts them.

## Development

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build -p quorgi-cli # the package's tests run the binary
npm --prefix packages/esm ci && npm --prefix packages/esm test
```

The workspace has five crates and one npm package:

```
crates/core/       domain model, config, credentials, coordination, snapshots, formatting
crates/providers/  one module per provider behind the registry; no scheduling or formatting
crates/api/        the `quorgi` library: the use cases every surface runs, the crate an embedder adds
crates/mcp/        the `quorgi-mcp` library: the MCP surface that `quorgi mcp` serves, three tools over stdio
crates/cli/        the `quorgi-cli` package: the `quorgi` binary and the ledgers it draws
packages/esm/      the `quorgi` npm package: a typed wrapper that runs the CLI and reads its JSON
```

CI runs format, clippy and tests on macOS and Linux, then the npm package's typecheck, tests and build. Provider responses are kept as fixtures under `crates/providers/tests/fixtures/`, including live captures, so a changed response shows up as a failing parse rather than a wrong number.

Design decisions live in `docs/adr/`, one page each. Product vocabulary — provider, account, window, snapshot, surface — is defined in `GLOSSARY.md`; the code and this README use those words in that sense. `docs/release.md` has the order the crates and the npm package are published in.

## License

Apache-2.0 &copy; [yelo](https://github.com/imyelo), 2026 - present
