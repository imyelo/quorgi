# Desktop app guide

Quorgi ships a native desktop client (`packages/desktop`) built with [MyGo](https://github.com/egoist/mygo) for macOS and Linux (GTK 3, no webview required). It bundles the `quorgi` CLI and shares the same configuration, credentials, coordination locks, and snapshots as the terminal and MCP surfaces.

## Install or build

### Prebuilt releases

Download the package for your platform from [GitHub Releases](https://github.com/imyelo/quorgi/releases):

- **macOS (`darwin/universal`)**: open `quorgi-<version>.dmg` and drag `Quorgi.app` to `Applications`.
- **Linux (`amd64`)**: install `.deb`, `.rpm`, `PKGBUILD`, or extract `.tar.gz` and run `install.sh` (installs under `~/.local`).

> [!NOTE]
> Release builds without an Apple Developer ID certificate are ad-hoc signed. If macOS Gatekeeper blocks a downloaded `Quorgi.app` on first launch, remove the quarantine attribute (`xattr -cr /Applications/Quorgi.app`) or build locally from source.

### Build from source

Requires Rust 1.99 or newer and Go 1.27.3 or newer:

```bash
go -C packages/desktop tool mygo build
```

`mygo build` runs `packages/desktop/bundle-cli.sh` to compile `quorgi-cli` in release mode, places it in `packages/desktop/resources/<os>-<arch>/bin/quorgi`, and writes packaged outputs under `target/desktop/<os>-<arch>/`:

- **macOS**: `Quorgi.app` and `quorgi-<version>-<arch>.dmg` (pass `-skip-dmg` to skip the disk image).
- **Linux**: `quorgi` executable, `.desktop` entry, `.tar.gz`, `install.sh`, `.deb`, `.rpm`, and `PKGBUILD`.

To build a universal macOS binary (`darwin/universal`), install both Apple Rust targets first:

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
QUORGI_DESKTOP_PLATFORMS=darwin/universal go -C packages/desktop tool mygo build -platform darwin/universal
```

### Run from source during development

```bash
cargo build -p quorgi-cli
QUORGI_BIN="$PWD/target/debug/quorgi" go -C packages/desktop run .
```

The app resolves the CLI binary in this order:

1. `QUORGI_BIN` environment variable, if set.
2. Bundled `bin/quorgi` inside the app resources (`Contents/Resources/bin/quorgi` on macOS, `bin/quorgi` next to the Linux executable).
3. `quorgi` on `PATH`.

If you use `QUORGI_HOME` or `env`-kind credentials (`ZAI_API_KEY`, `DEEPSEEK_API_KEY`, etc.), launch the executable from a shell that exports those variables.

## Main window

The main window opens on **All accounts**:

- Compare remaining percentages, prepaid balances, countdowns, banked reset cards, and observation age across enabled accounts.
- Recurring quota meters turn amber below `40%` remaining and red below `15%`. Banked reset cards expiring within `72` hours appear in amber in both the table and account details.
- Select any row to expand account details. When a provider reports both a percentage and an underlying quantity, the meter shows the percentage and the quantity appears underneath. Reset card expiries in details use local time (`YYYY-DD-MM HH:mm`).
- Use `Up` and `Down` arrow keys (or click neighboring accounts) to switch accounts while staying in detail view. Press `Escape` or click the back arrow to return to **All accounts**.
- Window height fits the visible content up to the available display work area.
- On macOS, closing the main window hides it and leaves the menu bar tray active; quit with `⌘Q` or the tray menu.

## Menu bar and tray widget

- **macOS**: click the menu bar corgi to toggle the quota widget; double-click it to open the main window; right-click for the tray menu (**Show quota widget**, **Open Quorgi**, **Settings…**, **Quit**).
- **Linux**: choose **Show quota widget** from the system tray menu.

Widget behavior:

- Drag the empty header area to move the widget and drag any edge or corner to resize it. Both choices are saved to `<config dir>/desktop-widget.json` between launches.
- Narrowing the widget hides window labels first (below `360` px), then quota bars (below `280` px), keeping the numbers visible.
- Click the pin icon in the header to keep the widget floating above other windows.
- Click **Quorgi** (or the open-window icon) in the header to open the main window, or click an account row to jump directly to its details.

## Settings

Open **Settings** from the gear button beside **Refresh** on **All accounts**, from the tray menu, or with `⌘,` / `Ctrl+,`:

- **Accounts**: drag row handles to reorder accounts within **Monitoring** or **Paused**, select an account to edit its label, monitoring state, credential, or provider options, or remove it from `config.toml` (leaving external credential files and keychain items untouched).
- **Add account**: scans local credential sources (`quorgi accounts discover --json`) alongside all 10 supported providers, and includes **Check access** for OS keychain credentials (`qianwen`, `antigravity`).
- **Misc**: edit display currency and conversion rates (`[display]`), per-provider `min_interval_secs` and `ttl_secs` (`[providers.<id>]`), and public IP preconditions (`[precondition.public_ip]`).

Settings changes call `quorgi settings read` and `quorgi settings apply`, writing `config.toml` atomically under the same lock and optimistic revision check as the CLI.

## Shortcuts

| Shortcut | Scope | Action |
| --- | --- | --- |
| `⌘R` / `Ctrl+R` | Main window, widget | Force an explicit refresh (`quorgi refresh --json`) |
| `⌘,` / `Ctrl+,` | Main window | Open Settings |
| `Up` / `Down` | Account detail view | Select previous or next account |
| `Escape` | Detail view, Settings | Return to previous view or All accounts |
| `Escape` or `⌘W` / `Ctrl+W` | Unpinned widget | Hide the flyout widget |
| `⌘Q` / `Ctrl+Q` | Widget | Quit Quorgi |

## Refresh behavior

The desktop main window and widgets share one in-memory ledger and on-disk snapshot cache:

1. On startup or refresh, the app reads cached snapshots first (`quorgi get --cached-only --json`) so existing numbers appear immediately.
2. If any account is stale or unobserved, it calls `quorgi get --json` to refresh due accounts through the shared coordinator.
3. While any desktop window or widget is visible, it rechecks for stale snapshots every 30 seconds.
4. Explicit refresh (`Refresh` or `⌘R` / `Ctrl+R`) calls `quorgi refresh --json`, bypassing failure backoff while still respecting `min_interval_secs` after a success.
5. If a refresh fails or a precondition holds it, the last known windows and balances remain displayed.

## Troubleshooting

| Symptom | Cause | Action |
| --- | --- | --- |
| `Couldn't update the ledger` with missing `quorgi` | Running unbundled without CLI on `PATH` | Set `QUORGI_BIN=/path/to/quorgi` or build via `mygo build` so `quorgi` is bundled. |
| `env` credentials missing when launched from Finder | GUI apps do not inherit shell exports | Launch from a shell that exports the variables, or switch the credential to `secret` or `file` in Settings. |
| `settings` conflict warning on save | `config.toml` was edited externally while Settings was open | Click **Reload settings** to fetch the latest revision and re-apply. |
