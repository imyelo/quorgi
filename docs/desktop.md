# Desktop app guide

Quorgi ships a native desktop client (`packages/desktop`) built with [MyGo](https://github.com/egoist/mygo) for macOS and Linux using GTK 3 without a webview. The app bundles the `quorgi` CLI and shares the same configuration, credentials, coordination locks, and snapshots as the terminal and MCP surfaces.

## Install or build

### Prebuilt releases

For a stable build, download the latest `desktop-v*` release, such as `desktop-v0.3.0`, from [GitHub Releases](https://github.com/imyelo/quorgi/releases/). Staging builds carry a **Pre-release** badge and a suffix such as `-preview.12`. The last desktop release under the old tag format is `v0.2.2`.

- **macOS (`darwin/universal`)**: Open `quorgi-<version>.dmg` and drag `Quorgi.app` to **Applications**.
- **macOS via Homebrew**: Once the cask is published in the shared tap, run `brew install --cask imyelo/tap/quorgi` to install `Quorgi.app` and link its bundled CLI as `quorgi`.
- **Linux (`amd64`)**: Install the `.deb`, `.rpm`, or `PKGBUILD` package, or extract the `.tar.gz` archive and run `install.sh` to install under `~/.local`.

> [!NOTE]
> Release builds without an Apple Developer ID certificate are ad-hoc signed. If macOS Gatekeeper blocks a downloaded `Quorgi.app` on first launch, run `xattr -cr /Applications/Quorgi.app` to remove the quarantine attribute, or build from source.

### Build from source

Building from source requires Rust 1.99 or newer and Go 1.27.3 or newer:

```bash
go -C packages/desktop tool mygo build
```

A source build on macOS produces an ad-hoc signed package. To sign a finished DMG with Developer ID, see [Signing and notarization](release.md#signing-and-notarization).

The `mygo build` command runs `packages/desktop/bundle-cli.sh` to compile `quorgi-cli` in release mode. It copies the binary to `packages/desktop/resources/<os>-<arch>/bin/quorgi` and writes packaged outputs under `target/desktop/<os>-<arch>/`:

- **macOS**: `Quorgi.app` and `quorgi-<version>-<arch>.dmg`, or `quorgi-<version>.dmg` for `darwin/universal`. Pass `-skip-dmg` to skip building the disk image.
- **Linux**: `quorgi` executable, `.desktop` entry, `.tar.gz`, `install.sh`, `.deb`, `.rpm`, and `PKGBUILD`.

To build a universal macOS package (`darwin/universal`), run `mise run pack-desktop --yes --unsigned --platform darwin/universal` (which installs both Apple Rust targets automatically), or invoke MyGo directly:

```bash
mise run pack-desktop --yes --unsigned --platform darwin/universal
# or directly:
rustup target add aarch64-apple-darwin x86_64-apple-darwin
QUORGI_DESKTOP_PLATFORMS=darwin/universal go -C packages/desktop tool mygo build -platform darwin/universal
```

Setting `QUORGI_DESKTOP_PLATFORMS` builds both Rust binaries in `bundle-cli.sh`, and `-platform darwin/universal` combines them into one macOS bundle.

### Run from source during development

```bash
mise run run-desktop
```

The task builds `quorgi-cli` in debug mode and launches the desktop app with `QUORGI_BIN` pointing at `target/debug/quorgi`. Pass `--isolated` to keep config, cache, and state under `.scratch/desktop-manual`, or set `QUORGI_HOME` before running the task to use another directory.

Without mise:

```bash
cargo build -p quorgi-cli
QUORGI_BIN="$PWD/target/debug/quorgi" go -C packages/desktop run .
```

The desktop app resolves the `quorgi` binary in this order:

1. The `QUORGI_BIN` environment variable, if set.
2. The bundled `bin/quorgi` inside the app resources (`Contents/Resources/bin/quorgi` on macOS, or `bin/quorgi` next to the Linux executable).
3. `quorgi` on `PATH`.

If you set `QUORGI_HOME` or use `env` credentials such as `ZAI_API_KEY` or `DEEPSEEK_API_KEY`, launch the desktop executable from a shell that exports those variables.

## Main window

<img src="../assets/desktop-overview.png" width="720" alt="Quorgi desktop All accounts window" />

The main window opens on **All accounts**, where you can compare remaining percentages, prepaid balances, reset countdowns, banked reset cards, and observation age across enabled accounts.

- Quota bars and percentages turn amber below `40%` remaining and red below `15%`.
- Recurring window countdowns turn amber when less than `40%` of the window duration remains and red below `15%`.
- Reset cards expiring within 72 hours appear in amber in both **Banked resets** and **Reset cards**. Expiries in **Reset cards** use local time (`YYYY-MM-DD HH:mm`).
- Clicking a row opens the account detail view. When a provider reports both a percentage and an underlying amount, the amount appears beneath the progress bar.
- Pressing `Up` or `Down`, or clicking the adjacent account preview rows, switches accounts inside the detail view. Pressing `Escape` or clicking **Back to all accounts** returns to **All accounts**.
- The window resizes vertically to fit its content, up to the available display work area.
- On macOS, closing the main window hides it and keeps the menu bar tray active. Pressing `⌘Q` or choosing **Quit** from the tray menu quits the app.

## Menu bar and tray widget

<img src="../assets/desktop-widget.png" width="380" alt="Quorgi desktop menu bar widget" />

- **macOS**: Click the menu bar icon to toggle the quota widget. Double-click it to open the main window. Right-click it for the tray menu (**Show quota widget**, **Open Quorgi**, **Settings…**, **Quit**).
- **Linux**: Choose **Show quota widget** from the system tray menu.

The widget supports these actions and layout rules:

- Drag the empty header area to move the widget, and drag any edge, corner, or bottom-right grip to resize it. Its size and position are saved to `<config dir>/desktop-widget.json`.
- Resize the widget below `360` px wide to hide window labels. Below `280` px wide, the widget also hides quota bars and shows only the numbers.
- Click **Pin widget** in the header to keep the widget floating above other windows.
- Click **Quorgi** or **Open main window** in the header to open the main window. Click any account row to open its detail view.

## Settings

Open **Settings** from the settings icon beside **Refresh** on **All accounts**, from the tray menu (**Settings…**), or by pressing `⌘,` on macOS or `Ctrl+,` on Linux.

- **Accounts** reorders accounts by dragging row handles within **Monitoring** or **Paused**, edits labels, monitoring state, credentials, and provider options, and removes accounts from `config.toml` while leaving external credential files and keychain items intact.
- **Add account** runs `quorgi accounts discover --json` under **On this device**, lists all 10 supported providers under **Choose a provider**, and checks OS keychain access for `qianwen` with **Check access**.
- **Antigravity** places its **Connection** section under **Advanced settings**, where you pick a **Mode**. **CLI** is the default, runs `agy`, and shows an optional **Program** field. **API** shows **Base URL** and reads the **OS Keychain** credential written by `agy`. The form displays only the field that the selected mode uses.
- **Misc → Common** on macOS lets you turn on **Hide Dock icon**. Choose **Save changes** to apply it immediately and remember it on this Mac. Double-click the menu bar icon to reopen Quorgi. If the menu bar is unavailable at launch, Quorgi keeps the Dock icon visible.
- On other platforms, **Misc** skips **Common** and opens **Currency & exchange rates** first. The shared tabs edit display currency and conversion rates (`[display]`), per-provider `min_interval_secs` and `ttl_secs` (`[providers.<id>]`), and public IP preconditions (`[precondition.public_ip]`).

Quorgi saves the Dock preference locally in `<config dir>/desktop-dock.json`. For shared settings, it reads `config.toml` with `quorgi settings read` and saves edits atomically with `quorgi settings apply` under the same configuration lock and revision check as `quorgi accounts add`.

## Shortcuts

| Shortcut | Scope | Action |
| --- | --- | --- |
| `⌘R` or `Ctrl+R` | Main window, widget | Force an explicit refresh (`quorgi refresh --json`) |
| `⌘,` or `Ctrl+,` | Main window | Open **Settings** |
| `Up` or `Down` | Account detail view | Select the previous or next account |
| `Escape` | Detail view, **Settings** | Return to the previous view or **All accounts** |
| `Escape`, `⌘W`, or `Ctrl+W` | Unpinned widget | Hide the flyout widget |
| `⌘Q` or `Ctrl+Q` | Widget (or macOS menu) | Quit Quorgi |

## Refresh behavior

The desktop main window and widgets share one in-memory ledger and one on-disk snapshot cache:

1. On startup or an implicit timer check, the app reads cached snapshots first with `quorgi get --cached-only --json` so stored numbers appear immediately.
2. If any account is stale or unobserved, the app runs `quorgi get --json` to refresh due accounts through the shared coordinator.
3. While the main window or widget is visible, the app checks for stale snapshots every 30 seconds.
4. Pressing **Refresh**, `⌘R`, or `Ctrl+R` runs `quorgi refresh --json`. An explicit refresh bypasses failure backoff while still respecting `min_interval_secs` after a success.
5. If a refresh fails or is held by a precondition, the app keeps the previous windows and balances.

## Troubleshooting

| Symptom | Cause | Action |
| --- | --- | --- |
| `Couldn’t update the ledger` with missing `quorgi` | Running unbundled without the CLI on `PATH` | Set `QUORGI_BIN=/path/to/quorgi`, add `quorgi` to `PATH`, or build with `go -C packages/desktop tool mygo build` so `quorgi` is bundled. |
| `env` credentials missing when launched from Finder or a desktop launcher | GUI apps do not inherit shell exports | Launch the executable from a shell that exports those variables, or switch the credential kind to `secret` or `file` in **Settings**. |
| `Settings changed on disk` warning on save | `config.toml` was edited externally while **Settings** was open | Click **Reload settings** to load the latest revision, then apply your changes again. |
