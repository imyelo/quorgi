# Antigravity's quota is read from its own client API, not from Code Assist

Antigravity is sold as a consumer plan, and `agy` is the CLI that uses it. The plan's
limits exist in two model families, each with a five-hour and a weekly window, and the
CLI draws them in `/usage`. There is no published usage API.

The obvious-looking route is wrong. `agy`'s OAuth token also opens
`cloudcode-pa.googleapis.com`, but `retrieveUserQuotaSummary` there answers `403
SUBSCRIPTION_REQUIRED` for a Google AI Pro account: that service meters Gemini Code
Assist, a different product. `/usage` in print mode is not a source either: the process
exits before the quota refresh returns and prints 100% with locally computed reset
times.

The route that answers is the AI Code service the CLI itself calls:

```text
GET https://aicode.googleapis.com/v1alpha:fetchQuotaStatus
GET https://aicode.googleapis.com/v1alpha:fetchLicenses
Authorization: Bearer <the CLI's OAuth token>
```

`fetchQuotaStatus` carries `quotaSummary.groups[].buckets[]`, each bucket with a
`bucketId`, a `refreshWindowLabel` (`weekly`/`5h`), a `remainingFraction`, and — for the
Gemini family only — a `resetTime`. `fetchLicenses` names the tier
(`Google AI Pro`). The token lives in the OS keychain as `gemini/antigravity`, wrapped
by the Go keyring library as `go-keyring-base64:<base64>` around
`{token:{access_token,expiry,…}}`.

## Decision

Read it. This meets ADR-0013's conditions: the credential is one another tool already
stores and quorgi only reads, the answer is fixed-shape JSON, and failure is stated as
401/403/429/5xx rather than inferred from a page.

- The provider id is `antigravity`, not `gemini`: ADR-0007 keeps identity with the wire
  and the credential, and this wire is AI Code's, not Code Assist's.
- The Code Assist endpoints are never used as a fallback or a proxy for these numbers.
- Core learns one generic keychain shape — the Go keyring envelope and a nested
  `token` object — because it is the credential store's format, not this provider's
  data.

## Consequences

- The summary's two families share the bucket names `Weekly Limit Remaining` and
  `Five Hour Limit Remaining`. The window name takes the family from the provider's own
  id prefix (`Gemini · 7d`, `3P · 5h`), because a flat ledger cannot nest groups.
- The third-party buckets state no reset moment. Their windows keep `resets_at` absent;
  the Gemini weekly clock is not copied onto them.
- The endpoint is undocumented and answers on a consumer host. If it starts answering
  401 or 404 for a valid login, the provider is finished rather than re-found by
  reverse-engineering the next client build (ADR-0013's operational rule).
- The token is refreshed by `agy`, never by quorgi. A stale keychain read degrades to
  `auth!` beside the last known numbers, which is ADR-0001 working as designed.

Later note (ADR-0019): the transport this ADR chose was wrong about the Gemini family.
`v1alpha:fetchQuotaStatus` answers a freshly anchored window for those buckets — always
`remainingFraction: 1`, with a reset one full window ahead of the call — while the CLI's
own panel is drawn from `POST daily-cloudcode-pa.googleapis.com/v1internal:retrieveUserQuotaSummary`
with the CLI's `User-Agent`. quorgi now reads the CLI by default and keeps the wire as an
opt-in mode. The finding below that the numbers live in the AI Code service, and that its
credential is read-only, still holds.
