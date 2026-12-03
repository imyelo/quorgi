# Maintaining the GitHub workflows

| Workflow | Trigger | Responsibility |
| --- | --- | --- |
| [CI](ci.yml) | Push or pull request | Test the CLI and its clients on macOS and Linux. Linux also runs the release automation tests. |
| [Component releases](release-please.yml) | Manual dispatch on protected `main` | Create or recover a release batch, select its delivery jobs, and advance `release` after they succeed. |
| [Desktop release delivery](release.yml) | Called by Component releases | Build the verified desktop commit, sign the macOS image, and attach the installers and checksums. |
| [Staging builds](staging.yml) | Push to `staging/*` | Select affected components and upload a plan and build artifacts for this run. |
| [Publish staging previews](staging-publish.yml) | Successful staging build | Verify the build and its artifacts, recompute preview versions, and attach the expected files to prereleases. |

## Where to make a change

Component IDs and release types come from the [release configuration](../../release-please-config.json). The [Release Please helpers](../release-please/) plan stable versions and stamp preview manifests. The Python [stable](../scripts/stable/) and [preview](../scripts/preview/) packages handle component selection, verification, and delivery. Both channels build the npm tarball with [pack-npm.sh](../scripts/pack-npm.sh).

Release jobs check out delivery tools at the workflow commit and verify the source against the release tag. Staging builds pin tools from `main` and build the staging commit in a separate checkout. The preview publisher runs from the default branch and reads manifests and artifacts as data. Keep the `Staging builds` workflow name and `staging.yml` filename in sync with the publisher trigger and its workflow identity check.

## Run the checks locally

Run these commands from the repository root with Git, mise, Node, Python 3.11+ and actionlint available.

```sh
actionlint
npm ci --prefix .github/release-please --ignore-scripts
npm test --prefix .github/release-please
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s .github/scripts
```

For release approvals, recovery and signing setup, see the [release guide](../../docs/release.md).
