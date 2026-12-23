# Contributing to quorgi

Thank you for contributing to quorgi.

Start feature and fix work from `main`, and open pull requests against `main`. Follow [Commit and PR conventions](#commit-and-pr-conventions) so Release Please computes versions and changelogs accurately. See [the release guide](docs/release.md) for formal releases, staging builds, and the `release` branch.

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
mise-tasks/        local launch (`run-desktop`), packaging (`pack-desktop`, `pack-npm`), signing (`sign-macos`), and CI helpers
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

To run the desktop app locally for manual testing, run `mise run run-desktop`; add `--isolated` to keep config, cache, and state under `.scratch/desktop-manual`. To verify package bundling locally without signing credentials, run `mise run pack-desktop --yes --unsigned` and `mise run pack-npm`, or run `mygo vet` and `mygo build -skip-dmg` directly (which compile `quorgi-cli` into the gitignored `packages/desktop/resources/<os>-<arch>/bin/quorgi` directory):

```bash
mise run pack-desktop --yes --unsigned
mise run pack-npm
go -C packages/desktop tool mygo vet
go -C packages/desktop tool mygo build -skip-dmg
```

`mise run check:desktop` and `mise run check:npm` build `quorgi-cli` automatically via `build:cli`. When running `go test` or `npm test` directly outside `mise`, run `cargo build -p quorgi-cli` first so the contract tests find `target/debug/quorgi`.

## Commit and PR conventions

Release Please parses commits on `main` using [Conventional Commits](https://www.conventionalcommits.org/) to compute component versions and changelogs.

```text
<type>(<scope>): <imperative summary>
```

Keep the summary lowercase and concise, with no trailing period.

| Type | Release Please effect (pre-1.0) | Changelog |
| --- | --- | --- |
| `feat` | Minor bump (`0.2.x` → `0.3.0`) | Included |
| `fix` | Patch bump (`0.2.x` → `0.2.(x+1)`) | Included |
| `feat!`, `fix!`, or `BREAKING CHANGE:` footer | Minor bump pre-1.0 (`bump-minor-pre-major: true`), major post-1.0 | Included |
| `perf`, `refactor`, `docs`, `test`, `build`, `ci`, `chore` | No version bump on its own | Hidden by default |

- **Scopes (optional).** Prefer workspace or area names (`core`, `providers`, `api`, `mcp`, `cli`, `esm`, `desktop`, `ci`, `docs`, `release`), or a provider name when scoped to one adapter. Release Please selects which components to release by changed file paths in [release-please-config.json](release-please-config.json), not by scope.
- **Explicit versions.** Add a `Release-As: <semver>` footer in the commit body when a component needs an explicit version (for example, shipping a new desktop installer on a Rust-only CLI change).
- **Git, Jujutsu (`jj`), and PR merges.** Write every `jj describe` or `git commit` message in Conventional Commits format. When you squash-merge a PR into `main`, make the **PR title** a valid Conventional Commit (Release Please reads the squashed commit subject). When you use merge or rebase commits, make sure every commit that lands on `main` follows this format.

## Conventions

- **Vocabulary.** Use the terms defined in [GLOSSARY.md](GLOSSARY.md) consistently across code, tests, and documentation.
- **Design decisions.** Record architecture changes in [docs/adr/](docs/adr/).
- **Provider fixtures.** Keep sanitized provider payloads under `crates/providers/tests/fixtures/` so adapter parsing changes are tested offline without network access.
- **Credentials in tests.** Never commit real tokens, API keys, cookies, or account emails in fixtures or test snapshots.
