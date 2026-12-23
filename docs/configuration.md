# Configuration reference

quorgi reads one configuration file and writes to it when you run `quorgi accounts add` or save changes in desktop **Settings** with `quorgi settings apply`.

## File locations

Set `QUORGI_HOME` to override all three directory roots at once. Without `QUORGI_HOME`, quorgi uses XDG base directories.

| Root | With `QUORGI_HOME` | Without `QUORGI_HOME` |
| --- | --- | --- |
| Configuration | `$QUORGI_HOME` | `$XDG_CONFIG_HOME/quorgi` or `~/.config/quorgi` |
| Cache | `$QUORGI_HOME/cache` | `$XDG_CACHE_HOME/quorgi` or `~/.cache/quorgi` |
| State | `$QUORGI_HOME/state` | `$XDG_STATE_HOME/quorgi` or `~/.local/state/quorgi` |

quorgi creates and reads these files under those roots:

| Path | Purpose |
| --- | --- |
| `<config dir>/config.toml` | Accounts and settings. |
| `<config dir>/secrets.toml` | Token table for `kind = "secret"`, kept at mode `0600`. |
| `<config dir>/credentials/<name>.json` | Managed credential written by `quorgi auth login`. |
| `<config dir>/herdr-plugin/herdr-plugin.toml` | Generated Herdr plugin manifest written by `quorgi setup --apply`. |
| `<config dir>/desktop-widget.json` | Saved desktop menu bar widget size and position. |
| `<config dir>/desktop-dock.json` | Dock icon visibility on macOS. The icon is visible by default. |
| `<cache dir>/snapshots/<id>.json` | Latest stored snapshot per account, replaced atomically. |
| `<state dir>/state.json` | Last attempt times, backoff levels, and freshness state per account. |
| `<state dir>/locks/<id>.lock` | Coordination lock file per account. |

## Example `config.toml`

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

## Accounts

Each `[[accounts]]` table declares one account. Surfaces display accounts in the order `config.toml` declares them.

| Field | Required | Default | Description |
| --- | --- | --- | --- |
| `id` | yes | none | Stable slug used as the snapshot file name and CLI selector. |
| `provider` | yes | none | One registered provider id from [the provider reference](providers.md). |
| `label` | no | The account `id` | Display name shown in ledgers and templates. |
| `enabled` | no | `true` | Set to `false` to keep the account in config without querying or displaying it. |
| `credential` | no | `{ kind = "none" }` | Where quorgi reads the account credential. |
| `options` | no | empty | Provider settings such as `base_url`, `mode`, `user_id`, or `upstream`. |

## Credentials

A credential entry is `{ kind = "...", name = "..." }`. Omit `name` when `kind` is `none`.

| `kind` | Source | quorgi writes it |
| --- | --- | --- |
| `env` | Environment variable named by `name`. | No |
| `secret` | Entry `name = "token"` in `<config dir>/secrets.toml`. | No |
| `file` | Absolute file path in `name`. | No |
| `keychain` | OS keychain entry named `service/account`. | No |
| `managed` | File `<config dir>/credentials/<name>.json` written by `quorgi auth login`. | Yes |
| `none` | No credential sent. | No |

quorgi does not expand `~` in a `file` credential path. Write the absolute path reported by `quorgi accounts discover`.

quorgi never refreshes credentials automatically. When a managed credential expires, run `quorgi auth login <account>`. When an external file or keychain credential expires, sign in again with the tool that owns it.

## Tab bar

The `[tabbar]` table configures `quorgi tabbar`.

| Key | Default | Description |
| --- | --- | --- |
| `accounts` | Every enabled account | Account ids to display, in order. |
| `default_format` | `"{short} {lefts[0]}"` | Default template for each account. |
| `formats` | empty | Per-account template overrides under `[tabbar.formats]`. |
| `max_accounts` | `2` | Maximum number of accounts shown on one line. |
| `budget_cells` | `32` | Maximum line width in display columns, capped at `80`. |
| `show_stale` | `true` | Append `~` to stale snapshots when `{stale}` is not placed in the template. |
| `trigger_refresh` | `true` | Start a detached refresh when shown data is stale. Set to `false` for a pure read. |

Herdr drops a tab bar line longer than 80 display columns. When a rendered line exceeds `budget_cells`, `quorgi tabbar` shrinks it in this fixed order:

1. Replace full account labels with short names.
2. Drop `%` signs from formatted percentages.
3. Drop trailing accounts behind `…`.
4. Reduce the first account to `{short} <first remaining percent>` and markers.
5. Truncate to `budget_cells`.

### Template tokens

An array index `i` counts windows that report a finite value, in provider order, starting at zero. A token whose account has no value prints nothing.

| Token | Output |
| --- | --- |
| `{short}` | Provider short name (`CX`, `DS`, `PEN`, `AGY`), or a short name derived from the label. |
| `{account}` | Account `label`. |
| `{provider}` | Provider id. |
| `{lefts}` | All remaining percentages in provider order, concatenated without a separator. |
| `{lefts[i]}` | Remaining percentage at index `i`. |
| `{useds}` | All used percentages in provider order, concatenated without a separator. |
| `{useds[i]}` | Used percentage at index `i`. |
| `{bars}` | Vertical bar glyphs (`▁` to `█`) representing remaining percentages, concatenated. |
| `{bars[i]}` | Single bar glyph for the window at index `i`. |
| `{balance}` | Account prepaid balance in its unit. |
| `{left}` | Countdown to the nearest window reset, such as `1h48m`. |
| `{reset}` | Alias for `{left}`. |
| `{plan}` | Provider plan name. |
| `{stale}` | `~` when stale and `show_stale` is `true`, otherwise empty. |
| `{meter}` | `{bars}` when the account has readable windows, otherwise `{balance}`. |

Consecutive spaces left by empty tokens collapse to a single space.

### Template filters

Pipe a token through filters inside braces, such as `{lefts | minimum | lte 40}`. Filters run left to right on typed values before final text formatting.

| Filter | Accepts | Effect |
| --- | --- | --- |
| `join "<sep>"` | Array (`{lefts}`, `{useds}`, `{bars}`) | Format each item and join with the literal separator between quotes. |
| `minimum` | Array | Keep the smallest number in the array. |
| `maximum` | Array | Keep the largest number in the array. |
| `lt N`, `lte N`, `gt N`, `gte N`, `eq N`, `ne N` | Number (except bars) | Keep the value when the comparison holds, otherwise print nothing. |
| `strip currency_symbol` | Single money balance | Print the money amount without its currency symbol. |
| `round N`, `floor N`, `ceil N` | Percent or money (single or array) | Round to `N` decimal places, where `N` is `0` through `9`. |

Threshold comparisons read raw units: percentages in points (`0` to `100`), countdowns in seconds, and balances in currency units. An unknown token, unknown filter, invalid argument, or mismatched filter type leaves the original `{...}` text unchanged.

## Display

The `[display]` table converts balances to one currency for display.

| Key | Default | Description |
| --- | --- | --- |
| `currency` | Provider currency | Target uppercase currency code for converted balances. |
| `rate` | empty | Manual conversion rates, written as units of `currency` per 1 unit of source currency. |

quorgi never fetches exchange rates from the network.

## Pane

The `[pane]` table configures the Herdr popup plugin generated by `quorgi setup`.

| Key | Default | Description |
| --- | --- | --- |
| `width` | `84` | Popup width as cell count or percentage string such as `"80%"`. |
| `height` | Measured (`29` fallback) | Popup height as cell count or percentage string. |
| `key` | `"prefix+u"` | Herdr keybinding that opens the popup. |

When `height` is omitted, `quorgi open` measures the rows needed for the accounts on disk and passes that height to Herdr.

## Provider overrides

The `[providers.<id>]` table overrides coordination intervals for every account using that provider.

| Key | Default | Description |
| --- | --- | --- |
| `min_interval_secs` | Provider default | Shortest allowed interval in seconds between refreshes of one account. |
| `ttl_secs` | Provider default | Age in seconds after which a snapshot is marked stale. |

```toml
[providers.zai]
min_interval_secs = 120
ttl_secs = 600
```

## Precondition

The `[precondition.public_ip]` table blocks refreshes when the machine's public IP address does not match an expected list.

```toml
[precondition.public_ip]
expect = ["203.0.113.7", "2001:db8::1"]
# endpoint = "https://your-mirror.example/ip"
```

| Key | Required | Default | Description |
| --- | --- | --- | --- |
| `expect` | yes | none | One IP address string or a non-empty list of IP address strings. |
| `endpoint` | no | Built-in echo endpoints | Custom plain-text IP echo URL. |

A custom endpoint must return the bare IP address in plain text. JSON wrappers are rejected.

When the IP address does not match or no endpoint responds, quorgi marks the refresh `held`, skips provider requests, and keeps previous numbers with their original observation time.
