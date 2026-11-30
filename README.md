<img src="https://raw.githubusercontent.com/imyelo/quorgi/main/assets/quorgi-logo.svg" width="120" alt="Quorgi logo" />

# quorgi

> **🐶 Layered local-first observer for AI subscription quotas, reset times, and prepaid balances across 10 providers, built to serve any client form from one shared application core.**

Provider adapters, request coordination, and the Rust application layer (`quorgi`) sit below every client surface, so a terminal ledger, Herdr tab bar, popup TUI, JSON CLI, MCP server, npm wrapper, or custom embedder all share the same snapshots and refresh rules.

```text
CX ▅▃ · OG ██▇ · PEN █▄ · GLM ▇▆ · DS ¥16.78 · Relay $64.99
```

## Features

- 🧱 **Layered, client-extensible architecture.** Separates `quorgi-core`, `quorgi-providers`, and the `quorgi` application crate (`crates/api`) from thin client surfaces, so new CLI, editor, agent, or library clients reuse one refresh, locking, and normalization pipeline.
- 📊 **Ten providers, one snapshot format.** Reads remaining quotas, reset times, reset cards, and prepaid balances into one normalized JSON snapshot per account.
- 🖥️ **Terminal ledger and interactive popup.** Prints a 64-cell summary via `quorgi get`, plain lines on pipes, and an 80-cell scrollable TUI via `quorgi pane`.
- 📌 **Herdr tab bar integration.** Renders a single-line status summary with `quorgi tabbar` and opens the popup on `prefix+u` after `quorgi setup --apply`.
- 🤖 **MCP server and typed JS wrapper.** Exposes `list_accounts`, `get_usage`, and `refresh_usage` over stdio via `quorgi mcp`, and provides `getUsage` and `listAccounts` in the `quorgi` npm package.
- 🔒 **Daemon-free request coordination.** Uses per-account file locks, provider minimum intervals, and failure backoff so concurrent callers never duplicate API requests.
- 💾 **Preserved history on failure.** Shows `auth!` on expired credentials and retains previous numbers with observation age during rate limits or held preconditions.
- 🔑 **Read-only external credentials.** Reads files and OS keychain items owned by other tools without modifying or rotating tokens.
- 🛡️ **Secret redaction and IP guard.** Masks tokens, JWTs, cookies, API keys, and emails in outputs, and optionally holds refreshes outside expected public IPs via `[precondition.public_ip]`.

## Install

Requires Rust 1.99 or newer.

```bash
cargo install quorgi-cli
```

To build from a local checkout instead, run `cargo install --path crates/cli`.

For JavaScript or TypeScript hosts (Node.js 22.18 or newer), install both the binary and the npm wrapper:

```bash
cargo install quorgi-cli
npm install quorgi
```

See [packages/esm/README.md](packages/esm/README.md) for the JavaScript API.

## Quick start

1. Scan for local credentials already present on your machine. `discover` writes nothing to disk.

```bash
quorgi accounts discover
# codex: supported
#   /Users/you/.codex/auth.json  credential file /Users/you/.codex/auth.json  id codex  new
```

2. Declare an account in `config.toml` using `accounts add`.

```bash
quorgi accounts add --id codex --provider codex --label Codex \
	--credential-kind file --credential-name /Users/you/.codex/auth.json
```

3. Fetch stale or unobserved accounts and print the 64-cell ledger.

```bash
quorgi get
```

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

In a color terminal at least 22 columns wide and 12 rows tall, `quorgi get`, `quorgi refresh`, and `quorgi pane` draw the corgi mascot above the ledger. Narrow terminals and terminals without color print the ledger alone. Piped output prints one plain line per window.

## Herdr tab bar and popup

quorgi integrates with Herdr 0.9.5 or newer to show a one-line tab bar slot and an interactive popup panel.

```bash
quorgi setup          # preview changes without writing files
quorgi setup --apply  # write Herdr config, plugin manifest, and keybinding
```

`quorgi setup --apply` creates backups of modified files, writes the `quorgi tabbar` entry and `prefix+u` keybinding to Herdr's `config.toml`, writes `<config dir>/herdr-plugin/herdr-plugin.toml`, and links the plugin. Restart the Herdr server after a manifest change.

## Commands

| Command | Behavior | Network |
| --- | --- | --- |
| `quorgi get [<account>] [--cached-only] [--verbose] [--json]` | Refresh stale or unobserved accounts, then print snapshots. | Refreshes unless `--cached-only` |
| `quorgi refresh [<account>] [--verbose] [--json]` | Force an explicit refresh (ignoring backoff) and write snapshots. | Unless inside minimum interval after success |
| `quorgi tabbar` | Print the one-line summary and spawn a detached refresh if shown data is stale. | Detached child only |
| `quorgi pane` | Open the interactive popup ledger, refreshing stale rows while open. | Background refresh while open |
| `quorgi open` | Ask Herdr to open the popup measured to the accounts on disk. | No |
| `quorgi accounts list [--json]` | Print declared accounts in config order. | No |
| `quorgi accounts add ...` | Append one validated account to `config.toml`. | No |
| `quorgi accounts discover [--json]` | Report discoverable credentials without modifying config. | Local magpie HTTP query only |
| `quorgi auth login <account> [--timeout <secs>]` | Run the provider device flow and write a managed credential. | Yes |
| `quorgi setup [--apply] [--config <path>] [--plugin-dir <path>]` | Preview or install the Herdr tab bar entry and popup plugin. | No |
| `quorgi doctor [--json]` | Inspect config, credentials, permissions, and snapshots offline. | No |
| `quorgi mcp [--verbose]` | Serve `list_accounts`, `get_usage`, and `refresh_usage` over stdio. | When a tool refreshes |
| `quorgi --version` | Print the CLI version. | No |

### Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success. `quorgi get` exits `0` even when an account snapshot records an error, `quorgi tabbar` exits `0` whenever it prints a line, and `quorgi mcp` exits `0` when stdin closes. |
| `1` | Account failure in `quorgi refresh`, timeout in `quorgi auth login`, or failed check in `quorgi doctor`. |
| `2` | Fatal configuration, filesystem, Herdr, or usage error. |

## Supported apps and providers

### Apps

| App | Integration | Capabilities | Reference |
| --- | --- | --- | --- |
| Terminal CLI and TUI | `quorgi get`, `quorgi refresh`, `quorgi pane` | 64-cell ledger, piped plain text, 80-cell interactive TUI | [Commands](#commands) |
| Herdr (`0.9.5+`) | `quorgi setup --apply`, `quorgi tabbar`, `quorgi open` | Tab bar status slot and `prefix+u` popup | [Herdr tab bar and popup](#herdr-tab-bar-and-popup) |
| Claude Code | `quorgi mcp` | `list_accounts`, `get_usage`, and `refresh_usage` over stdio | [MCP guide](docs/mcp.md) |
| Codex | `quorgi mcp` | `list_accounts`, `get_usage`, and `refresh_usage` over stdio | [MCP guide](docs/mcp.md) |
| OpenCode | `quorgi mcp` | `list_accounts`, `get_usage`, and `refresh_usage` over stdio | [MCP guide](docs/mcp.md) |
| Cursor | `quorgi mcp` via `~/.cursor/mcp.json` | `list_accounts`, `get_usage`, and `refresh_usage` over stdio | [MCP guide](docs/mcp.md) |
| MCP stdio clients | `quorgi mcp` | Protocol revisions up to `2025-11-25` and `2026-07-28` | [MCP guide](docs/mcp.md) |
| Node.js and TypeScript (`22.18+`) | `npm install quorgi` | Typed ESM wrapper (`getUsage`, `listAccounts`) over CLI JSON | [ESM README](packages/esm/README.md) |
| Rust | `quorgi` crate (`crates/api`) | Embeddable application layer over core and providers | [Development](#development) |

### Providers

| Id | Data read | Credential | Discovery |
| --- | --- | --- | --- |
| `codex` | 5-hour and weekly windows, plan, credits, reset cards | `file` (`auth.json`) | `$CODEX_HOME`, `~/.codex` |
| `zai` | 5-hour and weekly windows, reset cards, balance | API key | No |
| `opencode-go` | Rolling, weekly, and monthly windows | Bearer token | No |
| `minimax` | Per-model interval and weekly windows | API key | No |
| `newapi` | Site account balance or token allowance | Token or API key | No |
| `magpie` | Single upstream quota from local magpie | `none` | Local magpie HTTP API |
| `qianwen` | Token plan windows and pay-as-you-go balance | `keychain`, `file`, or `managed` | `~/.qianwen` |
| `deepseek` | Prepaid balance per currency | API key | No |
| `pen` | Plan name and period allowances | `file` (session JSON) | `~/.pencil` |
| `antigravity` | Gemini and third-party windows, plan name | `keychain` (`gemini/antigravity`) | `~/.gemini/antigravity-cli` |

See [the provider reference](docs/providers.md) for options, defaults, and endpoint behavior.

## JSON

Passing `--json` to `get` or `refresh` prints one versioned envelope. `schema_version` increments whenever the schema changes.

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

- `status` is one of `ok`, `unauthenticated`, `rate_limited`, `unavailable`, `misconfigured`, or `held`.
- Timestamps use ISO-8601 UTC.
- `age_secs` and `stale` are calculated at print time from `observed_at` and the provider's `ttl_secs`.

## MCP and JavaScript

- **MCP server.** Run `quorgi mcp` to expose `list_accounts`, `get_usage`, and `refresh_usage` over stdio to Claude Code, Codex, OpenCode, or Cursor. See [the MCP guide](docs/mcp.md).
- **JavaScript wrapper.** Install `quorgi` from npm for typed wrappers around `quorgi get --json` and `quorgi accounts list --json`. See [packages/esm/README.md](packages/esm/README.md).

## Limits

- No historical charts or time-series storage. Snapshots keep only the latest reading per account.
- No web dashboard, HTTP metrics endpoint, or push notifications.
- No automatic token refresh. Renew expired tokens in the tool that owns them, or run `quorgi auth login <account>` for managed credentials.
- No background polling daemon. Snapshots age unless a surface or script queries them.
- No cross-machine sync. All data stays under `QUORGI_HOME` or XDG directories.

## Documentation

| Document | Topic |
| --- | --- |
| [Configuration reference](docs/configuration.md) | `config.toml`, `secrets.toml`, `QUORGI_HOME`, tab bar templates and filters, preconditions |
| [Provider reference](docs/providers.md) | Supported providers, credential kinds, options, discovery, default intervals |
| [MCP server guide](docs/mcp.md) | Host setup, `QUORGI_HOME` forwarding, tool contracts, troubleshooting |
| [Architecture overview](docs/architecture.md) | Refresh flow, request coordination, locks, backoff, credential model |
| [Release guide](docs/release.md) | Publishing crates to crates.io and the wrapper to npm |
| [Glossary](GLOSSARY.md) | Domain terminology |
| [ADRs](docs/adr/) | Architecture decision records |
| [Contributing](CONTRIBUTING.md) | Development workflow, test checks, fixture conventions |
| [Security](SECURITY.md) | Credential handling, redaction, vulnerability reporting |

## Development

Run the full check suite from the repository root:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build -p quorgi-cli
npm --prefix packages/esm ci && npm --prefix packages/esm test
```

Repository layout:

```text
crates/core/       domain model, config, credentials, coordination, snapshots, formatting
crates/providers/  provider adapters and HTTP fixtures
crates/api/        `quorgi` library crate shared by CLI, pane, and MCP
crates/mcp/        `quorgi-mcp` stdio MCP server crate
crates/cli/        `quorgi-cli` binary crate (`quorgi`)
packages/esm/      `quorgi` npm package wrapping the CLI binary
```

To regenerate this directory overview, list `Cargo.toml` workspace members and `packages/esm/`.

## License

Apache-2.0. See [LICENSE](LICENSE).
