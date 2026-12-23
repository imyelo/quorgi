<img src="assets/quorgi-logo.svg" width="120" alt="Quorgi logo" />

# quorgi

> **🐶 Layered local-first observer for AI subscription quotas, reset times, and prepaid balances, built to power multiple clients from one shared application core.**

Provider adapters, request coordination, and the Rust application layer (`quorgi`) sit below every client, so the CLI, desktop app, TUI popup, Herdr plugin, MCP server, ESM wrapper, and custom Rust embedders all share the same snapshots and refresh rules.

```text
CX ▅▃ · OG ██▇ · PEN █▄ · GLM ▇▆ · DS ¥16.78 · Relay $64.99
```

## Features

- 🧱 **Layered, client-extensible architecture.** Separates `quorgi-core`, `quorgi-providers`, and the `quorgi` application crate (`crates/api`) from thin clients, so new CLI, editor, agent, or library clients reuse one refresh, locking, and normalization pipeline.
- 📊 **Normalized local snapshots.** Reads remaining quotas, reset times, reset cards, and prepaid balances across AI providers, relays, and aggregators into one JSON snapshot per account.
- 🖥️ **Terminal ledger and interactive popup.** Prints a 64-cell summary via `quorgi get`, plain lines on pipes, and an 80-cell scrollable TUI via `quorgi pane`.
- 🪟 **Native desktop app and menu bar widget.** Runs on macOS and Linux (GTK 3) with an expandable quota ledger, a menu bar widget you can pin, and a settings editor.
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

To install the desktop app, download the `.dmg` disk image on macOS or a `.deb`, `.rpm`, `PKGBUILD`, or `.tar.gz` package on Linux from [GitHub Releases](https://github.com/imyelo/quorgi/releases/). You can also [build the desktop app from source](#desktop-app).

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

## Desktop app

Quorgi includes a native desktop app (`packages/desktop`) for macOS and Linux (GTK 3). It opens on **All accounts** to compare remaining quotas, balances, reset countdowns, and reset cards across enabled accounts. Select an account row to inspect its windows, balances, and reset cards. Open **Settings** (`⌘,` on macOS, `Ctrl+,` on Linux) to discover local credentials, reorder or pause accounts, and edit `config.toml`.

<p>
<img src="assets/desktop-overview.png" width="500" alt="Quorgi desktop All accounts window" />
<img src="assets/desktop-widget.png" width="329" alt="Quorgi desktop menu bar widget" />
</p>

On macOS, click the menu bar icon to toggle the widget, or double-click it to open the main window. You can pin the widget to float above other windows. On Linux, open the widget from the system tray menu. The main window and widget share saved snapshots, check for stale accounts every 30 seconds while visible, and refresh immediately when you press `⌘R` or `Ctrl+R`.

Download a desktop release tagged `desktop-v*` for macOS (`.dmg`) or Linux (`.deb`, `.rpm`, `PKGBUILD`, or `.tar.gz`) from [GitHub Releases](https://github.com/imyelo/quorgi/releases/). To try a staging build, choose a `desktop-v*` tag marked **Pre-release**.

To run the desktop app from source for manual testing, run `mise run run-desktop`; pass `--isolated` to keep config, cache, and state under `.scratch/desktop-manual`. To build the packaged app from source instead (requires Rust 1.99 or newer and Go 1.27.3 or newer), run `mise run pack-desktop --yes --unsigned` (or invoke MyGo directly):

```bash
mise run pack-desktop --yes --unsigned
# or directly:
go -C packages/desktop tool mygo build
```

The build runs `packages/desktop/bundle-cli.sh` to compile `quorgi-cli` in release mode and writes the packaged app under `target/desktop/<os>-<arch>/`. For universal macOS builds, running from source, shortcuts, and troubleshooting, see [the desktop app guide](docs/desktop.md).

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
| `quorgi settings <read \| apply \| check-keychain <provider>>` | Read or atomically update `config.toml`, or check OS keychain access. | No |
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

## Supported clients and providers

### Clients

| Client | Entry point | Capabilities | Reference |
| --- | --- | --- | --- |
| CLI | `quorgi get`, `quorgi refresh`, `quorgi doctor` | 64-cell terminal ledger, piped plain text, `--json` output | [Commands](#commands) |
| TUI popup | `quorgi pane` | 80-cell interactive scrollable ledger with narrow card fallback | [Commands](#commands) |
| Herdr plugin (`0.9.5+`) | `quorgi setup --apply`, `quorgi tabbar`, `quorgi open` | Tab bar status line and `prefix+u` popup | [Herdr tab bar and popup](#herdr-tab-bar-and-popup) |
| MCP server | `quorgi mcp` | Stdio MCP server (`list_accounts`, `get_usage`, `refresh_usage`) for hosts such as Claude Code, Codex, OpenCode, and Cursor | [MCP guide](docs/mcp.md) |
| ESM wrapper (`Node.js 22.18+`) | `npm install quorgi` | Typed JavaScript and TypeScript wrapper (`getUsage`, `listAccounts`) over CLI JSON | [ESM README](packages/esm/README.md) |
| Desktop app | `Quorgi.app` (macOS), `quorgi` (Linux) | Native quota ledger, menu bar widget, and settings editor | [Desktop app guide](docs/desktop.md) |
| Rust library | `quorgi` crate (`crates/api`) | Embeddable application layer over `quorgi-core` and `quorgi-providers` | [Development](#development) |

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
| `antigravity` | Gemini and third-party windows, plan name | `none` (default CLI mode), or `keychain` (`gemini/antigravity`) for API mode | `~/.gemini/antigravity-cli` |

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
| [Desktop app guide](docs/desktop.md) | Install, build, menu bar widget, Settings, shortcuts, troubleshooting |
| [Configuration reference](docs/configuration.md) | `config.toml`, `secrets.toml`, `QUORGI_HOME`, tab bar templates and filters, preconditions |
| [Provider reference](docs/providers.md) | Supported providers, credential kinds, options, discovery, default intervals |
| [MCP server guide](docs/mcp.md) | Host setup, `QUORGI_HOME` forwarding, tool contracts, troubleshooting |
| [Architecture overview](docs/architecture.md) | Refresh flow, request coordination, locks, backoff, credential model |
| [Release guide](docs/release.md) | Publishing crates to crates.io, wrapper to npm, and desktop packages to GitHub Releases |
| [Glossary](GLOSSARY.md) | Domain terminology |
| [ADRs](docs/adr/) | Architecture decision records |
| [Contributing](CONTRIBUTING.md) | Development workflow, test checks, fixture conventions |
| [Security](SECURITY.md) | Credential handling, redaction, vulnerability reporting |

## Development

Development uses [mise](https://mise.jdx.dev) (`mise trust` once per checkout) to pin the same Rust, Node, and Go versions that CI runs:

```bash
mise run check          # runs check:rust, check:desktop, and check:npm
mise run check:ci       # runs release and preview automation unit tests
```

Without `mise`, run the underlying commands from the repository root:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build -p quorgi-cli
QUORGI_TEST_BIN="$PWD/target/debug/quorgi" CGO_ENABLED=0 go -C packages/desktop test ./...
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
packages/desktop/  native MyGo desktop client and app packaging
mise-tasks/        local and CI packaging, signing, and release helpers
```

To regenerate this directory overview, list `Cargo.toml` workspace members and the clients under `packages/`.

## License

Apache-2.0. See [LICENSE](LICENSE).
