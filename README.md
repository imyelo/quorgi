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
- 🪟 **Native desktop app and menu bar widget.** Runs natively on macOS and Linux (GTK 3) with an expandable quota ledger, floating or pinned menu bar widget, and GUI settings editor.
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

For the desktop app (`Quorgi.app` on macOS, `.deb`/`.rpm`/`PKGBUILD`/`.tar.gz` on Linux), download a release package from [GitHub Releases](https://github.com/imyelo/quorgi/releases) or build locally from `packages/desktop` (see [Desktop app](#desktop-app)).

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

The MyGo desktop app opens on **All accounts**. Compare remaining quota, balances, reset times, and banked resets in the table. Recurring resets appear in amber when less than 40% of the period remains and turn red below 15%. Banked resets expiring within three days appear in amber in both the table and account details. Details show each expiry in local time (`YYYY-DD-MM HH:mm`).

Select a row to expand the account. When a provider reports a quota percentage and a quantity, the progress bar shows the percentage and the quantity appears beneath it. The window adjusts its height to fit the readings, up to the space available on the display. Click a neighboring account or use `Up` / `Down` to switch accounts. Press `Escape` or click the back arrow to return to the table. Open **Settings** using the button beside **Refresh**, or press **⌘, / Ctrl+,**.

In **Settings**, **Add account** discovers local credential sources alongside all supported providers and checks OS keychain access before adding. **Accounts** lets you drag to reorder, edit labels or credentials, pause monitoring, or remove an account without deleting external credentials. **Misc** configures display currency and rates, per-provider refresh intervals, and `[precondition.public_ip]`.

On macOS, click the menu bar corgi to open the widget or double-click it to open the main window. Drag the empty header area to move the widget, drag any edge or corner to resize it, or pin it to float above other apps. Both size and position persist between launches. Closing the main window on macOS hides it while keeping the tray active (`⌘Q` quits). On Linux desktops with a system tray, choose **Show quota widget** from the tray menu.

The desktop window and widgets share saved snapshots and recheck for stale accounts every 30 seconds while visible. Use the refresh button or **⌘R / Ctrl+R** to request an update immediately. If a refresh fails, the last readings remain available.

Build the application on macOS or Linux from this checkout with Rust 1.99 and Go 1.27.3 or newer:

```bash
go -C packages/desktop tool mygo build
```

This runs `packages/desktop/bundle-cli.sh` to compile `quorgi-cli` in release mode and writes the packaged app (`Quorgi.app` and `.dmg` on macOS; executable, `.desktop`, `.tar.gz`, `install.sh`, `.deb`, `.rpm`, and `PKGBUILD` on Linux) under `target/desktop/<os>-<arch>/`. Pass `-skip-dmg` on macOS to skip building the disk image, or set `QUORGI_DESKTOP_PLATFORMS=darwin/universal` with `-platform darwin/universal` for a universal macOS build.

For development without packaging, run `go -C packages/desktop run .` with `quorgi` on `PATH` or `QUORGI_BIN` pointing to the CLI binary. If you use `QUORGI_HOME` or environment-based credentials, launch the executable from a shell that exports those variables. See [the desktop app guide](docs/desktop.md) for shortcuts, widget behavior, and troubleshooting.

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
| `quorgi settings <read \| apply \| check-keychain <provider>>` | Read or atomically update `config.toml` and check keychain access for the desktop app. | No |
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
| MyGo desktop app | `Quorgi.app` / `quorgi` | Native quota ledger, menu bar widget, and settings UI | [Desktop app guide](docs/desktop.md) |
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

Run the full check suite from the repository root:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build -p quorgi-cli
QUORGI_TEST_BIN="$PWD/target/debug/quorgi" go -C packages/desktop test ./...
npm --prefix packages/esm ci && npm --prefix packages/esm test
```

`mise run check` is the first three, under the Rust and Node versions `mise.toml` pins for CI. Development assumes mise: `mise trust` once per checkout.

Repository layout:

```text
crates/core/       domain model, config, credentials, coordination, snapshots, formatting
crates/providers/  provider adapters and HTTP fixtures
crates/api/        `quorgi` library crate shared by CLI, pane, and MCP
crates/mcp/        `quorgi-mcp` stdio MCP server crate
crates/cli/        `quorgi-cli` binary crate (`quorgi`)
packages/esm/      `quorgi` npm package wrapping the CLI binary
packages/desktop/  native MyGo desktop client and app packaging
```

To regenerate this directory overview, list `Cargo.toml` workspace members and the clients under `packages/`.

## License

Apache-2.0. See [LICENSE](LICENSE).
