# quorgi

Typed access to [quorgi](https://github.com/imyelo/quorgi) from JavaScript: how much of each AI subscription is left, when it resets, and what prepaid balance remains.

The package runs the `quorgi` CLI, reads the JSON it prints, and adds nothing else. It has no dependencies, no cache, no retry and no timeout of its own. Freshness, backoff, locks and the precondition stay in the CLI, where one implementation serves every surface.

## Requirements

- Node.js 22.18 or newer.
- The `quorgi` binary, on `PATH`, or named by `QUORGI_BIN`, or named by the `bin` option. There is no published binary yet; install it from a checkout with `cargo install --path crates/cli`.

## Install

The package is not published to npm yet. From a checkout, build it and install the tarball:

```bash
cd quorgi/packages/esm
npm ci && npm run build
npm pack                               # writes quorgi-0.1.0.tgz
cd /your/project
npm install /path/to/quorgi/packages/esm/quorgi-0.1.0.tgz
```

## Use

```ts
import { getUsage, listAccounts } from "quorgi";

const usage = await getUsage(); // what `quorgi get --json` prints
for (const account of usage.accounts) {
  const left = account.windows.map((w) => `${w.id} ${w.remaining_percent}%`).join(" ");
  console.log(account.account, account.status, left);
}

const stored = await getUsage({ cachedOnly: true }); // stored snapshots only: no request
const one = await getUsage({ account: "glm" }); // one account
const accounts = await listAccounts(); // what `quorgi accounts list --json` prints
```

`getUsage` resolves with the envelope of [`get --json`](https://github.com/imyelo/quorgi#json). `listAccounts` resolves with the accounts in the order the configuration declares them.

A failed account is not a rejected promise. It is in the envelope with its `status` and `error`, exactly as the CLI prints it:

```ts
const { accounts } = await getUsage();
for (const account of accounts) {
  if (account.status !== "ok") console.log(account.account, account.status, account.error?.message);
}
```

## Options

| Option | Applies to | Meaning |
| --- | --- | --- |
| `account` | `getUsage` | One account id, as `quorgi get <account>`. Left out, every enabled account. |
| `cachedOnly` | `getUsage` | Pass `--cached-only`: read what is stored and make no request. |
| `bin` | both | Path to the `quorgi` binary. The default is `QUORGI_BIN`, then `quorgi` on `PATH`. |
| `env` | both | Environment for the child, merged over the parent's. Use it for `QUORGI_HOME` when a host passes little of its own. |
| `signal` | both | An `AbortSignal`. Aborting it rejects with `QuorgiAbortedError`. |
| `timeoutMs` | both | Kill the child after this long and reject with `QuorgiTimeoutError`. There is no default: the CLI bounds its own waits. |

## Errors

Every rejection is a `QuorgiError` with a `code`:

| Class | `code` | When |
| --- | --- | --- |
| `QuorgiSpawnError` | `spawn` | The binary could not be started: not found, or not executable. |
| `QuorgiFailedError` | `failed` | The CLI exited non-zero: invalid configuration, an unknown account, a wrong invocation. `stderr` carries what it said. |
| `QuorgiMalformedError` | `malformed` | Exit 0, but stdout was not an envelope. |
| `QuorgiSchemaError` | `schema` | The envelope's `schema_version` is not the one this package reads: 4 for usage, 1 for accounts. Upgrade the older of the package and the binary. |
| `QuorgiTimeoutError` | `timeout` | `timeoutMs` passed. |
| `QuorgiAbortedError` | `aborted` | `signal` aborted. |

```ts
import { getUsage, QuorgiError, QuorgiSpawnError } from "quorgi";

try {
  await getUsage();
} catch (error) {
  if (error instanceof QuorgiSpawnError) console.error(error.message); // install quorgi, or name it with `bin`
  else if (error instanceof QuorgiError) console.error(error.code, error.message);
  else throw error;
}
```

## Types

`AccountSnapshot`, `Window`, `Balance`, `DeclaredAccount` and the rest mirror the CLI's JSON, field for field. `schema_version` only grows, and this package reads exactly one version of each envelope. A contract test runs the real binary to keep the types and the CLI equal.

`USAGE_SCHEMA_VERSION`, `ACCOUNTS_SCHEMA_VERSION`, `ACCOUNT_KEYS`, `WINDOW_KEYS` and `DECLARED_ACCOUNT_KEYS` are exported for a host that wants to check or display them.

## Development

```bash
cargo build -p quorgi-cli # repository root: the tests run the real binary
cd packages/esm
npm ci
npm run typecheck
npm test
npm run build
```

## License

Apache-2.0
