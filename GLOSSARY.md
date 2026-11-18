# quorgi

Local-first observer that answers one question: how much of each AI subscription is left, when it resets, and what prepaid balance remains.

## Language

**Provider**:
The service being queried — a model vendor or a relay platform — defined by its query protocol and the meaning of the numbers it returns.
_Avoid_: source, vendor type, integration

**Account**:
One explicitly declared, individually queryable unit belonging to exactly one provider. A provider may have several.
_Avoid_: profile, connection, credential

**Credential**:
A statement of where an account's secret is read from: an environment variable, this project's own secret store, an explicitly named external file, the OS keychain, a credential quorgi obtained itself, or nothing.
_Avoid_: auth, auto, import

**Managed credential**:
A credential quorgi obtained through its own login and stores under its config directory. Unlike a credential another tool owns, quorgi may write it (ADR-0006); it still never refreshes it, so expiry means an explicit login.
_Avoid_: auto token, cached auth

**Keychain credential**:
A read-only credential quorgi reads from the OS keychain by service and account, such as the qianwen CLI's `qianwen-cli/cli_credentials`.
_Avoid_: imported token, keyring

**Discovery**:
The read-only act of reporting accounts an adapter can see, without creating any. A candidate becomes an account only when a person confirms it.
_Avoid_: auto-import, sync, scan

**Adapter**:
The per-provider component that fetches and normalises one provider's numbers. It does not schedule, cache, or format.
_Avoid_: plugin, driver, fetcher

**Snapshot**:
The stored answer for one account at one moment: status, windows, balance, reset cards, observation time, and any error. Every surface reads it; it is the only source of truth for display.
_Avoid_: cache entry, reading, result

**Window**:
One limit or allowance an account reports, described by a stable id, a display name, a duration, and either a reset or an expiry.
_Avoid_: session, bucket, period

**Primary window**:
The one window an adapter designates to represent the account.
_Avoid_: main quota, default session

**Allowance**:
A window granted once for a fixed stretch of time, with a start and an expiry, and no reset.
_Avoid_: burst, promo, one-off quota

**Balance**:
Money or credits an account holds in advance, stated as an amount plus the unit it is measured in. A currency is one such unit, never a separate field.
_Avoid_: funds, credit, quota

**Unlimited**:
The provider saying an account's spending has no upper bound. It is a fact about the account, not a balance: it carries no number, and an account either is unlimited or is not.
_Avoid_: infinite, no limit, unmetered

**Plan**:
The provider's own name for the subscription tier an account is on. Display only; nothing branches on it.
_Avoid_: tier, subscription, quota level

**Reset card**:
A one-use token that resets a window early. It carries an optional expiry, and is displayed, never consumed.
_Avoid_: voucher, coupon

**Surface**:
Any host that shows or consumes quorgi's output — a terminal, a tab bar, a panel, an agent, an editor.
_Avoid_: carrier, host, UI

**Refresh**:
One coordinated attempt to bring one account's snapshot up to date. It may issue several provider requests, and it is the unit that locks, minimum intervals and backoff are measured in.
_Avoid_: poll, fetch, update, sync

**Request coordination**:
The shared arbitration that keeps several surfaces from querying the same account at once, and that remembers when each account was last attempted.
_Avoid_: rate limiter, scheduler, daemon

**Stale**:
A snapshot older than its provider's freshness target. It is still shown, marked as old.
_Avoid_: expired, outdated

**Precondition**:
A configured condition evaluated before a refresh issues any provider request. A refresh whose precondition fails is held, not failed.
_Avoid_: guard, gate, filter, check

**Held**:
The state of a refresh whose precondition failed: no provider request was made, no attempt or backoff is recorded, the previous numbers stay with their observation time, and the account says why it was held.
_Avoid_: skipped, blocked, failed
