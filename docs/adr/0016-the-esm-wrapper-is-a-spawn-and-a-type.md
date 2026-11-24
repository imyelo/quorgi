# The ESM wrapper is a spawn and a type, not a second client

PRD §4.9 lists four ways to read quorgi — the CLI's JSON, the Rust library, an ESM wrapper
and an MCP server — and asks that one snapshot read the same through all of them. MCP went
in-process on purpose: ADR-0011 says a stdio server should not pay a process per tool call.
A JavaScript host cannot make that choice. The library is Rust, and nothing in Node calls
it without a native module.

Three shapes were on the table. A Node-API addon would call `quorgi` in-process, at the
price of a compiled binary per platform and toolchain in every install. Speaking MCP to
`quorgi mcp` would keep one process alive, at the price of a JSON-RPC client, a lifecycle
to supervise, and a result that is the same document anyway. Spawning the CLI per call is
what the tab bar's host already does, and the CLI's JSON is the contract every other
surface is measured against.

## Decision

The wrapper spawns the CLI, parses one JSON object, and owns nothing else. Three rules
follow:

1. It holds no policy. No cache, no retry, no polling, no default timeout: freshness,
   backoff, the account lock and the precondition are decided in the CLI, where one
   implementation already serves every surface. A `timeoutMs` is offered for a host that
   wants one; none is imposed.
2. It reads exactly one version of each envelope. `schema_version` must equal the version
   the types describe — 4 for usage, 1 for the account list — or the call rejects. The
   number only grows when the shape changes (C32), so a typed wrapper that guessed would
   be typing a document it has never seen.
3. Its types are pinned to the binary, not copied and trusted. The key lists are compiled
   against the interfaces, and a contract test runs the real CLI and compares what it
   printed with those lists.

An account that failed is data, as in the CLI: `getUsage` resolves with the envelope and
the failure sits in the account's `status` and `error`. Only the wrapper's own failures
reject.

## Consequences

- One process per call. A host that asks on a timer or on demand pays milliseconds; a host
  that needs one long-lived process has `quorgi mcp`.
- Zero dependencies. The package is `node:child_process`, `JSON.parse` and types, so its
  install adds nothing to a host's tree and nothing to its audit.
- `--cached-only` is how a host opts out of requests: `getUsage({ cachedOnly: true })`
  reads what is stored and sends nothing.
- A new `schema_version` needs a new package release in the same change, and the contract
  test fails first if anyone forgets.
- The package does not read `config.toml`, the snapshots or `state.json`. It knows the
  CLI's stdout and nothing else, so the files can change without a release.
- Windows has no CI run. `bin` is an explicit path there until one does.
