# Architecture overview

quorgi separates data collection from display. Every output surface reads the same on-disk snapshots and shares the same request coordinator.

For exact term definitions, see [GLOSSARY.md](../GLOSSARY.md). Individual design decisions live in [docs/adr/](adr/).

## Refresh flow

```text
quorgi tabbar  ─┐
quorgi get     ─┼─▶ coordinator ──▶ adapter ──▶ provider API
quorgi pane    ─┤        │                          │
quorgi mcp     ─┤        ▼                          ▼
Quorgi desktop ─┘  state (lock, interval,      normalized observation
                   backoff, last attempt)            │
                                                     ▼
                                    cache/snapshots/<account>.json
                                                     │
                              every surface reads ───┘
```

A single refresh targets one account. An adapter may send multiple HTTP requests during one refresh, such as querying quota windows, reset cards, and balance. The coordinator tracks locks, minimum intervals, and backoff per refresh rather than per HTTP request.

## Request coordination

Four rules keep concurrent processes from duplicating requests:

1. **Per-account lock.** Each account has one lock file in `<state dir>/locks/`. A second process waits up to 8 seconds for an active refresh, then returns the stored snapshot with a timeout error.
2. **Minimum interval.** If a successful refresh happened within the provider's `min_interval_secs`, the coordinator reuses the stored snapshot.
3. **Failure backoff.** Failed implicit refreshes (`get`, `tabbar`, opening `pane`) wait for an exponential backoff before retrying. Explicit refreshes (`quorgi refresh`, pressing `r` in `pane`, MCP `refresh_usage`) bypass backoff and failed-attempt intervals, while still respecting the minimum interval after a success.
4. **Account isolation.** One account's lock, failure, or backoff never blocks or delays another account.

## No background daemon

quorgi runs no persistent daemon. Refreshes occur only when a surface triggers one:

- `quorgi get` and `quorgi refresh` refresh due accounts directly.
- `quorgi tabbar` prints the cached line first and spawns a detached single-account child process only when a displayed account is stale or unobserved. Setting `trigger_refresh = false` disables that child process.
- `quorgi pane` draws the cached frame immediately, asks the coordinator in the background, and rechecks every 30 seconds while open if any account becomes stale.
- `quorgi mcp` refreshes during `get_usage` and `refresh_usage` tool calls.
- The desktop app (`packages/desktop`) reads cached snapshots first with `quorgi get --cached-only --json`. If any account is stale or unobserved, it runs `quorgi get --json`. While the main window or widget is visible, the app checks for stale snapshots every 30 seconds. Manual refresh runs `quorgi refresh --json`. Settings edits read configuration with `quorgi settings read` and save changes with `quorgi settings apply` under the `config.toml` lock and revision check.

## Failures and held preconditions

When a provider request fails, quorgi preserves the previous windows and balances with their original `observed_at` timestamp, updates `status` (`unauthenticated`, `rate_limited`, `unavailable`, or `misconfigured`), and stores the redacted error message.

When `[precondition.public_ip]` does not match the machine's public IP address, the coordinator marks the refresh `held` before taking the account lock. No provider request runs, no attempt or backoff is recorded, and the previous numbers remain on disk with the hold reason.

## Read-only credentials and redaction

quorgi reads credentials from files, environment variables, `secrets.toml`, or the OS keychain without modifying them. Rotating an OAuth refresh token outside its owning CLI can invalidate that CLI's session, so quorgi leaves token renewal to the owning tool. The single exception is `credential.kind = "managed"` via `quorgi auth login`, which writes quorgi's own token file and still never auto-refreshes it.

Before errors, logs, `--json` output, or MCP responses leave the process, a redactor masks tokens, JWTs, cookies, API keys, and email addresses, including values echoed back by providers.
