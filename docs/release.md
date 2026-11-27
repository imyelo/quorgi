# Releasing

One version, two registries: five crates on crates.io and one package on npm. The
crates go first — the npm package is a wrapper that runs the binary
`cargo install quorgi-cli` puts on `PATH`, so a published wrapper without a
published binary is an error message for every user.

## What goes where

| Name | Registry | What a user gets |
| --- | --- | --- |
| `quorgi-core` | crates.io | domain model, configuration, credentials, coordination, snapshots |
| `quorgi-providers` | crates.io | provider adapters |
| `quorgi` | crates.io | the library an embedder adds |
| `quorgi-mcp` | crates.io | the MCP surface |
| `quorgi-cli` | crates.io | the `quorgi` binary |
| `quorgi` | npm | typed ESM wrapper that runs the binary |

`quorgi` names the library on purpose: it is what an embedder adds, and the bare
name mirrors the npm wrapper that carries the same word for a JavaScript host. The
cost, accepted on 2026-11-17, is that `cargo install quorgi` does not exist and the
binary is installed as `quorgi-cli`.

## Once per machine

```bash
cargo login        # crates.io token
npm login          # npm account, 2FA handled by the CLI
```

## Bump the version

The version lives in six places and they must agree:

- `[workspace.package] version` in the root `Cargo.toml`
- the four `version = "…"` entries under `[workspace.dependencies]` — crates.io
  drops the path and resolves the sibling from the registry, so a stale number
  here publishes a dependency on the previous release
- `packages/esm/package.json`, and the matching `version` fields in its
  `package-lock.json`

## Publish, in dependency order

```bash
cargo publish --dry-run -p quorgi-core
cargo publish -p quorgi-core

cargo publish -p quorgi-providers
cargo publish -p quorgi
cargo publish -p quorgi-mcp
cargo publish -p quorgi-cli

npm --prefix packages/esm publish
```

Only `quorgi-core` can be dry-run before the first release: every other crate
resolves its siblings from crates.io, so its dry run passes only after the crates
it depends on are live. Wait for the index to catch up — a "no matching package"
error on the next crate means a minute, not a broken manifest.

npm publishes the `dist` built by `prepack`, so no separate build step.

## Check it landed

```bash
cargo install quorgi-cli --force
quorgi --version                     # the version just published

cd "$(mktemp -d)" && npm install quorgi
node -e 'import("quorgi").then((m) => console.log(Object.keys(m)))'
```

Then look at the crates.io page: the README renders, the repository link
resolves, and docs.rs builds all five crates.

## If something is wrong

crates.io never releases a name, and a published version cannot be deleted.
Yank the version instead — `cargo yank --version 0.1.0 quorgi-core` — fix the
problem, and publish a patch. npm can unpublish within 72 hours, but a version
number is cheaper to leave alone and supersede.
