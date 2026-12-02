# Antigravity's API mode names itself, not the CLI

ADR-0019 chose two modes and let API mode send the CLI's own `User-Agent`, because
`POST daily-cloudcode-pa.googleapis.com/v1internal:retrieveUserQuotaSummary` answers `403
You do not have a valid license of this product` to every other client name. That was the
one place in quorgi that pretended to be another program, and the ADR said so in public:
an opt-in trade a person decided for themselves.

A quota reader has no business borrowing the vendor's identity. The header does not change
what the service measures, but it keeps a client that is not the CLI from being counted or
refused on its own terms, and it makes every build that sends it carry an impersonation.
The upstream request for a licence
(`.scratch/antigravity-provider/issues/01-ask-agy-for-a-license.md`) asks for the thing
that would make the header unnecessary; sending it while waiting answers the vendor's
question for them.

## Decision

API mode sends `quorgi/<version>` — the same `User-Agent` every other adapter sends, and
one build reports one client — and takes the `403` if that is the answer. No mode,
account, or credential switches the name back to the CLI's. Only the request's name
changes: the credential, the endpoint, `options.mode`, and the normalisation are the ones
ADR-0019 settled.

CLI mode stays the default and the mode whose numbers arrive. It runs `agy`, whose own
login and client identity are the vendor's business, and quorgi makes no request of its
own.

## Consequences

- API mode is refused with `403` on an ordinary consumer account until the vendor licenses
  a third-party client. Its failures stay `unavailable` and quote the service's own
  licence message, so the reason is visible rather than silent.
- The mode stays in the schema and in the settings form. Removing it would break a
  configuration people can write today and would have to return if a licence is granted;
  keeping it costs one branch and one honest failure.
- Nothing falls back to CLI mode automatically. `options.mode` is a decision a person wrote
  down (ADR-0019), and a refresh that quietly switched transports would hide the refusal
  instead of reporting it.
- `doctor` keeps reporting that the account is configured for API mode, and now says what
  that mode meets at the service.
- ADR-0019's choice of the CLI as the source, and its reasons for making the wire opt-in,
  stand. Only the borrowed name is gone.
