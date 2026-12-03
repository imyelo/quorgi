# Contributing to quorgi

Thank you for contributing to quorgi.

Start feature and fix branches from `dev`, and open pull requests against `dev`. Maintainers promote release-ready changes from `dev` to `main`. After a release PR merges, merge `main` back into `dev` so the next development cycle carries the updated component versions and changelogs. See [the release guide](docs/release.md) for staging builds and the `release` branch.

## Prerequisites

- [mise](https://mise.jdx.dev), trusted once with `mise trust`. It installs the Rust and Node versions in `mise.toml`, which are the ones CI builds with.
- Rust 1.99 or newer with `rustfmt` and `clippy`.
- Node.js 22.18 or newer, tested in CI on Node 24, and npm for `packages/esm`.
- Go 1.27.3 or newer for the MyGo desktop app.

## Workspace structure

```text
crates/core/       domain model, config, credentials, coordination, snapshots, formatting
crates/providers/  provider adapters and recorded HTTP fixtures
crates/api/        application crate (`quorgi`) called by CLI, pane, and MCP
crates/mcp/        stdio MCP server crate (`quorgi-mcp`)
crates/cli/        CLI binary crate (`quorgi-cli`)
packages/esm/      typed npm wrapper (`quorgi`) around the CLI binary
packages/desktop/  native MyGo desktop client around the same CLI
```

## Run checks locally

CI runs these checks on macOS and Linux for every push and pull request:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build -p quorgi-cli
QUORGI_TEST_BIN="$PWD/target/debug/quorgi" go -C packages/desktop test ./...
go -C packages/desktop vet ./...
go -C packages/desktop build -o ../../target/quorgi-desktop .
npm --prefix packages/esm ci
npm --prefix packages/esm run typecheck
npm --prefix packages/esm test
npm --prefix packages/esm run build
```

To verify desktop app bundling, run `mygo vet` and `mygo build -skip-dmg`. These commands build `quorgi-cli` into the gitignored `packages/desktop/resources/<os>-<arch>/bin/quorgi` directory:

```bash
go -C packages/desktop tool mygo vet
go -C packages/desktop tool mygo build -skip-dmg
```

Build `quorgi-cli` before running the desktop or npm contract tests. The tests run the compiled CLI with a temporary configuration and local fixture servers.

## Conventions

- **Vocabulary.** Use the terms defined in [GLOSSARY.md](GLOSSARY.md) consistently across code, tests, and documentation.
- **Design decisions.** Record architecture changes in [docs/adr/](docs/adr/).
- **Provider fixtures.** Keep sanitized provider payloads under `crates/providers/tests/fixtures/` so adapter parsing changes are tested offline without network access.
- **Credentials in tests.** Never commit real tokens, API keys, cookies, or account emails in fixtures or test snapshots.
