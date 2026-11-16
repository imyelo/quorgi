# Managed credentials: quorgi may store a token it obtained itself

ADR-0001 says quorgi reads credentials and never refreshes or writes them. That rule
exists for a specific hazard: refreshing a token another tool owns either rotates the
owner's copy away or loses the compare-and-save race. A token quorgi obtained through
its own login has no owner to race.

## Decision

A provider may expose a managed login when its management token can only be obtained
through an OAuth device flow and there is no readable credential file to reuse.
`quorgi auth login <account>` runs that flow and writes the result under
`<config dir>/credentials/<name>.json` with mode 0600:

```json
{
  "access_token": "…",
  "expires_at": "2026-12-01T00:00:00Z",
  "account_id": "…"
}
```

The account declares `credential = { kind = "managed", name = "<name>" }`.

- quorgi judges `expires_at` before a request and reports `unauthenticated` when it
  has passed. It never refreshes: no refresh endpoint is documented, and the qianwen
  CLI ignores the `RefreshToken` it receives. The observed qianwen lifetime is about
  48 hours; the owner runs the login again.
- The login command is explicit. `get`, `refresh`, the tab bar and the pane never
  open a browser and never prompt.
- The token is never printed. The file is created with mode 0600; the directory with
  0700.
- Only qianwen uses this today. A second provider needs its own flow, not a generic
  "store any token" command.

## Read-only keychain credentials

A provider whose owner already maintains a login in the OS keychain is read through
`credential = { kind = "keychain", name = "service/account" }`. This is read-only and
does not need a managed login. On this machine, the qianwen CLI writes
`qianwen-cli/cli_credentials` with `{access_token, expires_at, user}`; quorgi reads it
and judges the same `expires_at`.

`accounts discover` offers that candidate when `~/.qianwen` exists, without reading
the keychain entry. The user confirms the account; the next refresh reads it.

## Consequences

- ADR-0001 still governs credentials another tool owns. Managed credentials are a
  narrow exception for a token quorgi itself obtained.
- The auth endpoints are not a public contract. They are the same endpoints the
  official qianwen CLI uses, and a change there breaks both clients together.
- Expiry still requires an interactive login. The benefit is that the machine needs no
  qianwen CLI, Node, or keychain entry.
