# Antigravity's numbers come from its own CLI, and the wire is an opt-in

ADR-0018 chose `GET aicode.googleapis.com/v1alpha:fetchQuotaStatus` as the source, on the
strength of a live capture where its fractions matched the CLI's panel. A month of use
says otherwise. Across every refresh since, the two Gemini buckets came back
`remainingFraction: 1` with a `resetTime` exactly one window ahead of the moment of the
call — the signature of a window created on demand, not of a limit being consumed. The
third-party buckets were real, which is why the mistake survived capture: half of the
answer agreed.

The panel is not drawn from that call. Intercepting the CLI while it printed `/quota`
showed the request that actually feeds it:

```text
POST https://daily-cloudcode-pa.googleapis.com/v1internal:retrieveUserQuotaSummary
User-Agent: antigravity/cli/1.5.20 (aidev_client; os_type=darwin; arch=arm64; …)
{"project":"aicode-consumers"}
```

The same OAuth token opened it, and its numbers matched the panel to the last digit —
including the Gemini weekly window ADR-0018 had reported as full. The service routes on
the client's name: with any other `User-Agent` it answers `403 You do not have a valid
license of this product`, which is what the original research recorded and read as "this
route is closed". It was closed to us, not to the CLI.

## Decision

Two modes, chosen by `options.mode`, and never inferred from the credential: `"cli"`
runs the program, `"api"` asks the service.

The switch is `options.mode`, the same key NewAPI uses for its two endpoints. A
credential says where a secret comes from and never how a provider is asked: qianwen's
three credential kinds all read one wire, and no adapter here picks a transport by looking
at a token. Reusing the credential as the switch would have made "CLI mode with the
keychain entry, so the plan name still shows" — a legitimate account — silently turn into
the impersonating mode, which is the implicit behaviour this ADR exists to avoid. The
program itself is `options.binary`; an unknown `mode` is refused by `settings apply` and
reported by `doctor` as `account.antigravity_mode` before a refresh ever runs.

**CLI mode is the default** (`options.mode = "cli"`). quorgi runs the CLI and reads its own answer:
`agy -p /quota --output-format json --log-file /dev/null`, bounded at 45 seconds because a
signed-out CLI waits a minute for a code nobody can type. The CLI owns the login, so the
account needs no credential at all, and quorgi makes no request of its own. The registry
says as much: a provider may declare `[no_credential]`, and then a credential that cannot
be resolved is not a failed refresh — repairing an expired token is exactly what the
command does.

**API mode is opt-in and borrows the client's name** (`options.mode = "api"`). It reads the
keychain token and asks the service directly, sending the CLI's own `User-Agent`. This is
the one thing in quorgi that impersonates another client, and it is opt-in for that
reason: a person who writes the mode has decided the trade, and nobody gets it by
default.

`GET aicode.googleapis.com/v1alpha:fetchLicenses` still names the plan, with quorgi's own
`User-Agent`; it answered that way before this change and needs no borrowed name. The
label is a decoration, so it is attempted only when a token is configured, and its failure
costs nothing but the label.

`.scratch/antigravity-provider/issues/01-ask-agy-for-a-license.md` records the request to
be sent upstream: a client id, an API key, or a published usage endpoint that answers a
third-party reader without being mistaken for the vendor's own binary. Until that exists,
API mode carries the borrowed name and CLI mode carries the twelve-to-twenty-five
seconds of starting a language server.

## Consequences

- Command mode inherits the CLI's bugs as well as its truth. The fractions move by about a
  percentage point between calls tens of seconds apart with no reset in between, and the
  display now does the same. That is what the panel shows, which is the point.
- A bucket with no reset arrives as `1970-01-01T00:00:00Z` rather than an absent field.
  Read literally it is a countdown to 1970; it is read as "no reset", which is what HTTP
  mode's absent field means, so both modes produce the same window.
- Command mode costs a process per refresh. Every run of the CLI writes a log into its own
  data directory, so the invocation names `/dev/null`; at a five-minute interval the
  alternative is a few hundred files a day.
- An account without a credential shows no plan name. Discovery now proposes exactly
  that — CLI mode, `credential = { kind = "none" }` — because a candidate that points
  at a keychain entry the default mode never reads would fail an hour after the CLI last
  ran. A person who wants the label keeps the keychain credential, and the plan call
  degrades to nothing when the token is stale.
- The `base_url` override now means API mode's host only. CLI mode asks whatever
  program `options.binary` names, and has no host to point anywhere.
- ADR-0018's decision is superseded for the transport; its finding that the numbers live
  in the AI Code service, and that the credential is read-only, still stands.

Later note (ADR-0020): API mode no longer sends the CLI's `User-Agent`. It sends the build's
own `quorgi/<version>` and is refused with `403` until the vendor licenses a third-party
client; CLI mode remains the mode that answers. The rest of this ADR stands.
