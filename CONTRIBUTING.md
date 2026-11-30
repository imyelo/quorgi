# Contributing to quorgi

Thank you for contributing to quorgi.

## Prerequisites

- [mise](https://mise.jdx.dev), trusted once with `mise trust`. It installs the Rust and Node versions in `mise.toml`, which are the ones CI builds with.
- Rust 1.99 or newer with `rustfmt` and `clippy`.
- Node.js 22.18 or newer and npm (tested in CI on Node 24) for `packages/esm`.

## Workspace structure

```text
crates/core/       domain model, config, credentials, coordination, snapshots, formatting
crates/providers/  provider adapters and recorded HTTP fixtures
crates/api/        application crate (`quorgi`) called by CLI, pane, and MCP
crates/mcp/        stdio MCP server crate (`quorgi-mcp`)
crates/cli/        CLI binary crate (`quorgi-cli`)
packages/esm/      typed npm wrapper (`quorgi`) around the CLI binary
```

## Run checks locally

CI runs these checks on macOS and Linux for every push and pull request:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build -p quorgi-cli
npm --prefix packages/esm ci
npm --prefix packages/esm run typecheck
npm --prefix packages/esm test
npm --prefix packages/esm run build
```

Build `quorgi-cli` before running `packages/esm` tests because the contract tests execute the compiled binary.

## Conventions

- **Vocabulary.** Use the terms defined in [GLOSSARY.md](GLOSSARY.md) consistently across code, tests, and documentation.
- **Design decisions.** Record architecture changes in [docs/adr/](docs/adr/).
- **Provider fixtures.** Keep sanitized provider payloads under `crates/providers/tests/fixtures/` so adapter parsing changes are tested offline without network access.
- **Credentials in tests.** Never commit real tokens, API keys, cookies, or account emails in fixtures or test snapshots.
