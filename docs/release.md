# Release guide

quorgi publishes one synchronized version across two registries: five crates on crates.io and one package on npm. Publish the crates first because the npm wrapper executes the `quorgi` binary installed by `cargo install quorgi-cli`.

## Packages

| Name | Registry | Contents |
| --- | --- | --- |
| `quorgi-core` | crates.io | Domain model, config, credentials, coordination, snapshots |
| `quorgi-providers` | crates.io | Provider adapters |
| `quorgi` | crates.io | Application library crate |
| `quorgi-mcp` | crates.io | Stdio MCP server crate |
| `quorgi-cli` | crates.io | `quorgi` CLI binary |
| `quorgi` | npm | Typed ESM wrapper spawning the CLI binary |

`quorgi` names the Rust library crate so it matches the npm wrapper package name. Install the CLI binary as `quorgi-cli`.

## Authenticate once per machine

```bash
cargo login
npm login
```

## Bump the version

Update the version number in all six locations so they match:

1. `[workspace.package] version` in `Cargo.toml`.
2. All four `version = "..."` entries under `[workspace.dependencies]` in `Cargo.toml` (`quorgi-core`, `quorgi`, `quorgi-mcp`, `quorgi-providers`). crates.io strips path fields and resolves siblings from the registry.
3. `version` in `packages/esm/package.json`.
4. Matching `version` fields in `packages/esm/package-lock.json`.

## Publish in dependency order

```bash
cargo publish --dry-run -p quorgi-core
cargo publish -p quorgi-core

cargo publish -p quorgi-providers
cargo publish -p quorgi
cargo publish -p quorgi-mcp
cargo publish -p quorgi-cli

npm publish              # run inside packages/esm; npm publish ignores --prefix
```

Only `quorgi-core` passes `--dry-run` before the first release because the other crates resolve their workspace siblings from crates.io. If the next `cargo publish` reports a missing crate, wait a minute for the crates.io index to update and retry.

`npm publish` runs `prepack` automatically and builds `packages/esm/dist`.

## Verify the release

```bash
cargo install quorgi-cli --force
quorgi --version

cd "$(mktemp -d)" && npm install quorgi
node -e 'import("quorgi").then((m) => console.log(Object.keys(m)))'
```

Confirm on crates.io that each crate's README renders, repository links resolve, and docs.rs builds all five crates.

## Recover from a bad release

crates.io never deletes a published version or frees a crate name. Yank the broken version, fix the bug, and publish a patch release:

```bash
cargo yank --version 0.1.0 quorgi-core
```

Leave broken npm versions in place and supersede them with a new patch version.
