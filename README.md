<div align="center">

<img src="https://raw.githubusercontent.com/imyelo/quorgi/main/assets/quorgi-logo.svg" width="120" alt="Quorgi logo" />

# quorgi

**Check remaining AI subscription quotas, reset times, and prepaid balances across 10 providers from one local snapshot.**

quorgi reads credentials your local tools already store, caches one snapshot per account on disk, and outputs the same numbers across a terminal ledger, a Herdr tab bar and popup, JSON stdout, an MCP server, and a typed npm wrapper.

```text
CX 57% · GLM 81%
```

</div>

## Overview

Every subscription provider exposes usage in a different console, CLI, or API. quorgi normalizes those readings into one per-account snapshot on disk without running a background daemon or creating an external service account.

- **Ten providers.** Supports `codex`, `zai`, `opencode-go`, `minimax`, `newapi`, `magpie`, `qianwen`, `deepseek`, `pen`, and `antigravity`.
- **Shared snapshots.** The CLI ledger, `quorgi tabbar`, `quorgi pane`, `--json`, `quorgi mcp`, and the `quorgi` npm package read the same stored files.
- **Coordinated requests.** Per-account file locks, provider minimum intervals, and failure backoff keep concurrent callers from duplicating API requests.
- **Preserved history on failure.** Expired logins show `auth!` and rate-limited accounts keep their previous numbers and observation age.
- **Read-only external credentials.** Files and OS keychain entries owned by other tools are never modified or rotated.
- **Secret redaction.** Tokens, JWTs, cookies, API keys, and email addresses are masked before errors, logs, `--json`, or MCP responses leave the process.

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

## Providers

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
