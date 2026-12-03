# Contributing to quorgi

Thank you for contributing to quorgi.

Start feature and fix branches from `dev`, and open pull requests against `dev`. Maintainers promote release-ready changes from `dev` to `main`. After a release PR merges, merge `main` back into `dev` so the next development cycle carries the updated component versions and changelogs. See [the release guide](docs/release.md) for staging builds and the `release` branch.

## Prerequisites

- [mise](https://mise.jdx.dev), trusted once with `mise trust`. It installs the Rust, Node, Go, and `age` versions in `mise.toml`, which are the ones CI builds with.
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
mise-tasks/        packaging (`pack-desktop`, `pack-npm`), signing (`sign-macos`), and CI helpers
```

## Run checks locally

CI runs `mise run check` on macOS and Linux for every push and pull request:

```bash
mise run check          # runs check:rust, check:desktop, and check:npm
mise run check:rust     # cargo fmt, clippy, and workspace tests
mise run check:desktop  # builds quorgi-cli, then runs Go tests, vet, and build
mise run check:npm      # npm wrapper typecheck, contract tests, and build
mise run check:ci       # release and preview automation unit tests
```

To verify package bundling locally without signing credentials, run `mise run pack-desktop --yes --unsigned` and `mise run pack-npm`, or run `mygo vet` and `mygo build -skip-dmg` directly (which compile `quorgi-cli` into the gitignored `packages/desktop/resources/<os>-<arch>/bin/quorgi` directory):

```bash
mise run pack-desktop --yes --unsigned
mise run pack-npm
go -C packages/desktop tool mygo vet
go -C packages/desktop tool mygo build -skip-dmg
```

`mise run check:desktop` and `mise run check:npm` build `quorgi-cli` automatically via `build:cli`. When running `go test` or `npm test` directly outside `mise`, run `cargo build -p quorgi-cli` first so the contract tests find `target/debug/quorgi`.

## Conventions

- **Vocabulary.** Use the terms defined in [GLOSSARY.md](GLOSSARY.md) consistently across code, tests, and documentation.
- **Design decisions.** Record architecture changes in [docs/adr/](docs/adr/).
- **Provider fixtures.** Keep sanitized provider payloads under `crates/providers/tests/fixtures/` so adapter parsing changes are tested offline without network access.
- **Credentials in tests.** Never commit real tokens, API keys, cookies, or account emails in fixtures or test snapshots.
