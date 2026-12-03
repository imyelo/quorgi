# quorgi

Typed JavaScript and TypeScript wrapper around the `quorgi` CLI.

The package spawns the `quorgi` binary, parses its JSON stdout, and returns typed objects. It adds no cache, retry loop, or default timeout. Freshness, backoff, locking, and preconditions stay in the CLI.

## Requirements

- Node.js 22.18 or newer.
- The `quorgi` binary installed on `PATH`, or configured through `QUORGI_BIN` or the `bin` option. This package ships no binary.

## Install

```bash
cargo install quorgi-cli
npm install quorgi
```

## Usage

```ts
import { getUsage, listAccounts } from "quorgi";

const usage = await getUsage();
for (const account of usage.accounts) {
	const left = account.windows
		.map((w) => `${w.id} ${w.remaining_percent}%`)
		.join(" ");
	console.log(account.account, account.status, left);
}

const stored = await getUsage({ cachedOnly: true });
const one = await getUsage({ account: "glm" });
const accounts = await listAccounts();
```

`getUsage` returns the [`quorgi get --json`](https://github.com/imyelo/quorgi#json) envelope. `listAccounts` returns declared accounts in configuration order.

An account error does not reject the promise. Inspect `account.status` and `account.error` on each item in `accounts`:

```ts
const { accounts } = await getUsage();
for (const account of accounts) {
	if (account.status !== "ok") {
		console.log(account.account, account.status, account.error?.message);
	}
}
```

## Options

| Option | Applies to | Description |
| --- | --- | --- |
| `account` | `getUsage` | Single account id, equivalent to `quorgi get <account>`. Omit to query all enabled accounts. |
| `cachedOnly` | `getUsage` | Pass `--cached-only` to read stored snapshots without network requests. |
| `bin` | Both | Path to the `quorgi` binary. Defaults to `QUORGI_BIN`, then `quorgi` on `PATH`. |
| `env` | Both | Environment variables merged over `process.env`, useful for passing `QUORGI_HOME`. |
| `signal` | Both | `AbortSignal` to cancel execution. Rejects with `QuorgiAbortedError`. |
| `timeoutMs` | Both | Kill the child process after this duration in milliseconds and reject with `QuorgiTimeoutError`. |

## Errors

Every rejected promise throws a `QuorgiError` subclass with a `code` property.

| Class | `code` | Cause |
| --- | --- | --- |
| `QuorgiSpawnError` | `spawn` | The `quorgi` binary could not be started or found. |
| `QuorgiFailedError` | `failed` | The CLI exited non-zero, such as invalid config or an unknown account id. Inspect `stderr`. |
| `QuorgiMalformedError` | `malformed` | Exit status was `0`, but stdout was not valid envelope JSON. |
| `QuorgiSchemaError` | `schema` | Envelope `schema_version` does not match this package (`4` for usage, `1` for accounts). |
| `QuorgiTimeoutError` | `timeout` | Execution exceeded `timeoutMs`. |
| `QuorgiAbortedError` | `aborted` | The `signal` aborted execution. |

```ts
import { getUsage, QuorgiError, QuorgiSpawnError } from "quorgi";

try {
	await getUsage();
} catch (error) {
	if (error instanceof QuorgiSpawnError) {
		console.error(error.message);
	} else if (error instanceof QuorgiError) {
		console.error(error.code, error.message);
	} else {
		throw error;
	}
}
```

## Types and constants

Exported interfaces (`AccountSnapshot`, `Window`, `Balance`, `DeclaredAccount`) mirror the CLI JSON fields in order.

The package also exports `USAGE_SCHEMA_VERSION`, `ACCOUNTS_SCHEMA_VERSION`, `ACCOUNT_KEYS`, `WINDOW_KEYS`, and `DECLARED_ACCOUNT_KEYS` for runtime schema checks. Contract tests execute the built CLI binary to verify that these keys match the binary output.

## Development

From the repository root, `mise run check:npm` builds `quorgi-cli`, typechecks, runs the wrapper and contract tests, and compiles `dist/` (`mise run pack-npm` packs the `.tgz` tarball).

To run the steps manually without `mise`, build the CLI binary from the repository root first:

```bash
cargo build -p quorgi-cli
cd packages/esm
npm ci
npm run typecheck
npm test
npm run build
```

## License

Apache-2.0.
