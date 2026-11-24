# The MCP surface speaks both protocol eras and keeps no session

MCP's revision `2026-07-28` removed the `initialize` handshake: a client now states its
protocol version in each request's `_meta` and may ask `server/discover`. The hosts that
are installed today still open with `initialize` — the TypeScript SDK's latest published
release (1.32.2) has no `server/discover` at all, and `rmcp` 3.11.0 probes for it only
under an opt-in lifecycle mode. A server written for one era is silent for the other half
of the machines it is launched on.

The obvious route, the official Rust SDK, was not available on this code's terms: `rmcp`
is built on tokio and offers no synchronous server, while everything below the surface
here is blocking code written without an async runtime (C25).

## Decision

`quorgi mcp` speaks JSON-RPC 2.0 over stdio itself, with `serde_json` and nothing else,
and answers both eras from what each request carries:

- a request whose `params._meta` names `io.modelcontextprotocol/protocolVersion` is a
  `2026-07-28` request: its result carries `resultType` and the server's `_meta`, and
  `tools/list` and `server/discover` also carry `ttlMs` and `cacheScope`;
- every other request is a pre-2026 request: `initialize` is answered with the client's
  own version when that is one of the four earlier revisions, and no result carries a
  modern field;
- the server keeps no session. It does not remember an `initialize`, does not wait for
  `notifications/initialized`, and does not refuse a request for arriving early.

The 2026-07-28 specification describes a dual-era server as one that "selects its
behavior from how the client opens". This takes that literally: the era belongs to the
request, not to the process.

## Consequences

- One binary serves a host from either era, in whatever order it sends: `initialize`
  first, `server/discover` first, or a bare `tools/list`.
- The four earlier revisions share one result shape. For a server with only tools their
  whole difference is two optional fields, and the text block that every era reads is
  always there.
- There is no gate to get wrong, and none to lean on. Anything that needs per-session
  state later — a request the server makes, a call cancelled halfway — is a change to
  this design, not a flag on it.
- Requests are answered one at a time. A refresh can hold the loop for as long as the
  account lock's timeout; a tools-only host calls one tool at a time, so a queue is the
  price of staying synchronous.
- When the older era is gone from the installed base, `initialize` and `ping` are deleted
  and nothing else moves.
- `rmcp` stays out until it runs without a runtime. What it would replace is a handful of
  methods, and a protocol revision is now a table of versions and result fields rather
  than an SDK upgrade.
