# A held refresh is not a failed one

A refresh sometimes must not issue its provider request — the first
precondition is the machine's public IP, so that subscriptions are only
queried from the networks a person trusts. The cheap implementation was
already there: fail the refresh through the existing failure path and let
`cfg!` or `!` mark the account. It is wrong on all three counts that
matter. `Misconfigured` tells the person to fix a config that is valid
when the network is the problem. The failure path records an attempt, so
backoff suppresses the next implicit refresh for one to thirty minutes —
including after the network is right again, which is precisely when a
query is wanted. And an account whose numbers are fine gets pinned to an
error marker over data that never stopped being true.

## Decision

A refresh stopped by a precondition is *held*, a state distinct from every
failure:

- `Status::Held` (envelope v4) with the reason in the error message;
  `Snapshot::held` keeps the numbers and the observation time.
- `Outcome::Held` writes no attempt record and applies no backoff. The
  next refresh that comes due re-evaluates, so the account un-holds itself
  when the condition passes again. Explicit triggers (`refresh`, the
  pane's `r`) bypass backoff but never the precondition, and they re-read
  the public IP past the memo.
- The verdict sits after TTL reuse — fresh data is never overwritten by a
  hold — and before the account lock, so a held account never contends it.

Layering follows the existing direction: the policy (what must match, what
the verdict is) is pure code in `core`; the wire (asking an echo endpoint)
is `providers`; the wiring (one verdict per `App::query`, the cross-process
memo in the shared coordination state) is `api`. An undetermined public IP
fails closed: the feature exists to keep requests off the wrong network,
and an unknown network is treated as one.

## Consequences

- The JSON envelope moves to schema v4 with a sixth status; consumers that
  branch on status must learn `held`. `refresh` exits 1 on a held account
  under the existing "not Ok" rule.
- Tab bar, ledger and pane carry a `hold!` marker, so every surface says
  why no new numbers are coming, in the spirit of ADR-0008.
- An echo endpoint learns the machine's address — that is its function;
  no credential or account information is sent, and HTTPS only.
- Dual-stack networks may answer v4 or v6 depending on routing; matching
  is exact against the configured list, and listing both families'
  addresses is the remedy. A precondition adds one echo request per minute
  while surfaces are running, deduplicated through the shared state.
