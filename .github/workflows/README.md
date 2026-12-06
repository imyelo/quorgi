# Maintaining the GitHub workflows

| Workflow | Trigger | Responsibility |
| --- | --- | --- |
| [CI](ci.yml) | Push or pull request | Run `mise run check` on macOS and Linux, plus `mise run check:ci` on Linux. |
| [Component releases](release.yml) | Push to protected `main`, or manual dispatch on protected `main` (switch from default `dev`) | Run `googleapis/release-please-action`, deliver released packages in isolated environments, and fast-forward `release`. |
| [Staging previews](staging.yml) | Push to `staging/*` | Select affected components via `mise`, stamp preview versions, build packages, and publish GitHub prereleases. |

## Division of responsibilities

- **[`release-please-config.json`](../../release-please-config.json) and [`.release-please-manifest.json`](../../.release-please-manifest.json)** configure upstream [Release Please](https://github.com/googleapis/release-please) with its native `cargo-workspace` plugin.
- **`mise.toml` and [`mise-tasks/`](../../mise-tasks/)** own all tool versions (`rust`, `node`, `go`, `age`), checks (`check`, `check:rust`, `check:desktop`, `check:npm`, `check:ci`), unprivileged builds (`pack-npm`, `pack-desktop`), macOS DMG signing (`sign-macos`), and hidden CI helpers (`ci:stable`, `ci:staging`).

## Run checks locally

```sh
actionlint
mise run check:ci
```

For release approvals, recovery, and signing setup, see the [release guide](../../docs/release.md).
