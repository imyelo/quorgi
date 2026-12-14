# Release guide

## Branches and tags

| Branch | Purpose |
| --- | --- |
| `main` | Default branch. Receives day-to-day feature and fix pull requests. Release Please maintains formal release PRs here. |
| `release` | Points to the latest commit whose formal release batch finished delivery. Only the release workflow advances this branch. |
| `staging/<channel>` | Triggers downloadable prerelease builds of a development commit, such as `staging/preview` or `staging/beta`. |

Use `<component>-v<semver>` for each new tag. Component IDs come from the `component` field in [release-please-config.json](../release-please-config.json). The Rust component IDs are `rust-quorgi-core`, `rust-quorgi-providers`, `rust-quorgi`, `rust-quorgi-mcp`, and `rust-quorgi-cli`. The npm wrapper uses `npm-quorgi`, and the desktop app uses `desktop`. Each tag identifies that component at one source commit. Legacy tags such as `v0.2.2` continue to identify their original downloads.

## Publish a formal release

1. Merge feature and fix pull requests into `main` following [Commit and PR conventions](../CONTRIBUTING.md#commit-and-pr-conventions). Each push to the protected `main` branch automatically runs **Component releases** (`release-please`), opening or updating a release PR with the affected components, versions, and changelogs.
2. Review the release PR and merge it when ready to approve the release.
3. Merging the release PR into `main` automatically runs **Component releases** again. Release Please creates the approved component tags and GitHub Releases, and that run delivers their packages. (To trigger a run manually, open **Actions → Component releases → Run workflow** on `main`, keep `release-please` selected, and leave the tag empty.)

### What ships

| Change | Components in the release PR | Delivery |
| --- | --- | --- |
| Desktop change | Desktop | Build the desktop packages and attach them to the desktop release |
| npm wrapper change | npm `quorgi` | Publish the wrapper to npm |
| CLI change | `quorgi-cli` (plus desktop when `packages/desktop` or `Release-As` is included) | Publish the crate (and desktop bundle if released) |
| Rust library change | That crate and its workspace dependents (`cargo-workspace`) | Publish the selected crates in dependency order |

Each crate stores its version in `crates/*/Cargo.toml`. The npm package uses `packages/esm/package.json`, and the desktop app uses `packages/desktop/mygo.json`. CI builds `quorgi-cli` and runs the npm wrapper's contract tests on every push and pull request. Update the wrapper or its compatibility requirements when the CLI interface changes.

Release Please uses the official `googleapis/release-please-action` and its built-in `cargo-workspace` plugin configured in [release-please-config.json](../release-please-config.json). Because desktop releases track `packages/desktop` independently of `crates/*`, include a `packages/desktop` change (or a `Release-As` commit footer) when you want a Rust-only CLI change to ship a new desktop installer as well.

The first plan starts the five crates and the npm wrapper at their published version, `0.2.1`. The desktop app starts at `0.2.2`, the last legacy release with desktop assets. After the selected packages have shipped, CI fast-forwards `release` to their tagged commit.

The release workflow consumes the components released in the same run. This matters because tags created with the repository's `GITHUB_TOKEN` do not start another push workflow, per [GitHub's workflow trigger rules](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/trigger-a-workflow#triggering-a-workflow-from-a-workflow). A Release Please PR created with that token can show **Approve workflows to run** on GitHub. Start its checks and review their results before merging.

## Download a staging build

When a commit is ready to share, advance a `staging/<channel>` branch to that commit. Each push builds the affected packages. A successful build publishes them on GitHub Releases with the **Pre-release** badge. Choose the desktop tag for the universal macOS DMG or Linux amd64 packages, the npm tag for a `.tgz`, or a Rust tag for that crate's `.crate` source archive. Staging builds publish only to GitHub Releases, not to crates.io, npm, or Homebrew. The macOS preview is ad-hoc signed.

On each staging push, mise compares the channel’s previous head with the new commit. It reads Rust dependencies from the Cargo workspace. The root `mise.toml` adds the desktop app’s dependency on the bundled CLI. On the first push, CI compares with the common ancestor of the staging commit and `release` (falling back to the legacy desktop release or `main`). A missing or divergent previous head triggers a full build, as does a staging snapshot that predates the mise project graph.

| Changed input | Staging packages |
| --- | --- |
| Project guides under `docs/` or package tests excluded from the download | None |
| Desktop UI or resources | Desktop installers for macOS and Linux |
| npm wrapper | npm tarball |
| CLI implementation | CLI source package and desktop installers |
| Rust library | That crate, its dependent crates, and the desktop app when the bundled CLI changes |

A Rust source archive also needs any local dependency whose code differs from the version on crates.io. The build includes those prerequisite crates, even if they changed in an earlier staging push. Shared packaging or toolchain changes can select every package.

Use a channel such as `preview` or `beta`. Each package takes the next patch above its source baseline, followed by the channel and the staging build's run number. For example, a desktop baseline of `0.2.2` on `staging/preview` gives `desktop-v0.2.3-preview.12` on run 12. Rerunning the same build keeps the tag. The tag points to the staging commit, and the downloadable packages carry the generated version. Homebrew tracks formal desktop releases.

To build Rust from source, use the GitHub source archive for the tag. It includes the entire Cargo workspace and its path dependencies. Individual `.crate` archives contain a single crate, and their preview dependencies are available as sibling release assets.

## Configure GitHub before the first release

- Protect `main`, require reviewed PRs and passing CI, and enable **Allow GitHub Actions to create and approve pull requests** in the repository's Actions settings. The release workflow checks that GitHub reports `main` as protected and fails if dispatched from another branch.
- Add a tag ruleset for `refs/tags/v*` and `refs/tags/*-v*` that restricts updates, deletions, and force pushes. Do not enable **Restrict creations**. Both `release.yml` and `staging.yml` create tags with `GITHUB_TOKEN`, and the bypass list of a user-owned repository cannot select GitHub Actions. With creations restricted, Release Please fails with `Cannot create ref due to creations being restricted`. A tag that someone creates by hand does not trigger a delivery, because release jobs publish only the components that Release Please reports in the same run.
- Seed `release` from the last formal release (initially `v0.2.2`). Add a branch ruleset that restricts deletions and force pushes on it. Do not enable **Restrict updates**, because the `advance-release` job fast-forwards `release` with `GITHUB_TOKEN`. That job also refuses to move a divergent branch.
- Restrict push access on `staging/*` to maintainers. Only the final `publish` job in `staging.yml` requests `contents: write` to create GitHub prereleases.
- Restrict the `crates-io`, `npm`, `macos-signing`, and `release-recovery` environments to the **selected branch `main`** (not "all protected branches", so other protected branches cannot access them). Put Apple credentials in `macos-signing` as described below. Configure required reviewers for `release-recovery`.
- On crates.io, add a GitHub Actions [trusted publisher](https://crates.io/docs/trusted-publishing) to each crate: `quorgi`, `quorgi-core`, `quorgi-providers`, `quorgi-mcp`, and `quorgi-cli`. Use repository owner `imyelo`, repository `quorgi`, workflow filename `release.yml`, and environment `crates-io` for all five. The publish job exchanges its GitHub Actions identity for a short-lived crates.io token.
- In the npm settings for the `quorgi` package, add a [trusted publisher](https://docs.npmjs.com/trusted-publishers/) for GitHub Actions. Set the organization or user to `imyelo`, repository to `quorgi`, workflow filename to `release.yml`, and environment name to `npm`. Allow `npm publish` and leave `npm dist-tag` disabled. The publish job authenticates with GitHub Actions OIDC.

To test release delivery and preview selection locally, run `mise run check:ci` (or `node --test mise-tasks/ci/ci.test.mjs`).

## Local packaging

```bash
mise run pack-desktop --check --platform darwin/universal
mise run pack-desktop --yes --unsigned --platform darwin/universal
mise run pack-desktop --platform darwin/universal
mise run pack-npm
```

`pack-desktop --check` prints the target plan without building. Passing `--unsigned` produces an ad-hoc signed DMG without release credentials; omitting `--unsigned` signs and notarizes the DMG via `mise -E release run sign-macos` using a disposable keychain populated from `mise.release.local.toml`. Outputs are written under `target/desktop/darwin-universal/`. `pack-npm` typechecks, builds, and packs the npm `.tgz` archive under `target/npm/`.

## Homebrew tap

After the desktop release has its final assets, manually update `Casks/quorgi.rb` in `imyelo/homebrew-tap`.

1. Set `version` to the desktop release version and `sha256` to the `quorgi-<version>.dmg` entry in that release's `SHA256SUMS.txt`.
2. On the first desktop component release, change the cask's download URL from the legacy `v<version>` tag to `desktop-v<version>`.
3. Run `brew style Casks/quorgi.rb` and `brew audit --cask --strict imyelo/tap/quorgi` in the tap checkout. The installation command is `brew install --cask imyelo/tap/quorgi`.

## Build the desktop app

Building the desktop app requires Rust 1.99 or newer and Go 1.27.3 or newer. `mygo build` runs `packages/desktop/bundle-cli.sh` to compile `quorgi-cli --release --locked` and embed it inside the app bundle:

```bash
# Host platform (for example darwin/arm64 or linux/amd64)
go -C packages/desktop tool mygo build

# Universal macOS bundle and DMG (requires both Apple Rust targets installed)
rustup target add aarch64-apple-darwin x86_64-apple-darwin
QUORGI_DESKTOP_PLATFORMS=darwin/universal go -C packages/desktop tool mygo build -platform darwin/universal
```

Outputs are written under `target/desktop/<os>-<arch>/`:

- **macOS**: `Quorgi.app` and `quorgi-<version>-<arch>.dmg`, or `quorgi-<version>.dmg` for `darwin/universal`. Direct MyGo builds use ad-hoc signing. The `pack-desktop` and `sign-macos` tasks sign the DMG separately.
- **Linux**: `quorgi` executable, `quorgi.desktop`, `quorgi.png`, `quorgi-<version>-linux-<arch>.tar.gz`, `install.sh`, `.deb`, `.rpm`, and `PKGBUILD`.

### Signing and notarization

Both local signing and CI run the same [`mise-tasks/sign-macos`](../mise-tasks/sign-macos) task against an ephemeral disposable keychain. The `[env]` table in [mise.release.toml](../mise.release.toml) defines the public `QUORGI_MACOS_SIGNING_IDENTITY` string, and five environment variables supply the signing and notarization credentials:

| Variable | Contents |
| --- | --- |
| `MACOS_SIGNING_CERTIFICATE` | base64 of the exported `.p12` Developer ID certificate |
| `MACOS_SIGNING_PASSWORD` | password of that `.p12` |
| `MACOS_NOTARY_KEY` | base64 of the `AuthKey_<key-id>.p8` App Store Connect API key |
| `MACOS_NOTARY_KEY_ID` | key ID of that API key (10 characters) |
| `MACOS_NOTARY_ISSUER` | issuer UUID shown above the key list in App Store Connect |

#### Local setup (encrypted with age)

Store the five variables once in the untracked `mise.release.local.toml` using `mise`'s built-in `age` encryption:

```bash
base64 < Certificate.p12 | tr -d '\n' | mise set --file mise.release.local.toml --age-encrypt --stdin MACOS_SIGNING_CERTIFICATE
mise set --file mise.release.local.toml --age-encrypt --prompt MACOS_SIGNING_PASSWORD
base64 < "$HOME/private_keys/AuthKey_${KEY_ID}.p8" | tr -d '\n' | mise set --file mise.release.local.toml --age-encrypt --stdin MACOS_NOTARY_KEY
mise set --file mise.release.local.toml MACOS_NOTARY_KEY_ID="$KEY_ID" MACOS_NOTARY_ISSUER="$ISSUER_ID"
```

An API key (team key, `Developer` role) is revocable on its own. Download the `.p8` once from App Store Connect, keep it out of the repository, and delete plaintext copies after storing the encrypted values. To override the signing identity on one machine, set `QUORGI_MACOS_SIGNING_IDENTITY` in `mise.release.local.toml`.

With the `release` environment configured, sign an existing disk image with:

```bash
mise -E release run sign-macos target/desktop/darwin-universal/quorgi-0.2.2.dmg
```

It imports the `.p12` into a disposable keychain, signs the bundled CLI and app, notarizes and staples the app, then signs, notarizes, and staples the new DMG before deleting the temporary keychain. It saves the result in `signed/` beside the input, with the original filename. An existing output file stops the task. To select another destination, pass its path as the second argument. Use `--skip-notarize` to skip notarization for one run. Gatekeeper's verdict is visible via `spctl -a -vv -t exec Quorgi.app` (`source=Unnotarized Developer ID` until stapled, and `accepted` after).

For a manual desktop delivery, check out the approved desktop release tag before building. Attach the finished DMG under its release filename and update its entry in the same release's `SHA256SUMS.txt` using `shasum -a 256` on that final file. Preserve the checksums of the other assets.

#### CI signing credentials

Configure the same five `MACOS_*` secrets in the GitHub `macos-signing` environment. With all five secrets absent, CI passes `--allow-unsigned` and publishes the original ad-hoc image. An incomplete credential group fails the release.

To rotate the API key in App Store Connect, open **Users and Access**, select **Integrations**, revoke the old key, and generate a new one. Replace the three `MACOS_NOTARY_*` values in `macos-signing` (and locally via `mise set`). Revoking the key does not affect already notarized builds. Only future notarization submissions stop.

## Verify delivery

Check the versions listed in the approved release PR against the channels it selected. For crates, check each crate's version on crates.io. For npm, inspect `npm view quorgi@<version> version` and run `npm audit signatures` after installing it. For desktop, download the packages and `SHA256SUMS.txt` from its component tag, then verify the checksum of the download. The bundled CLI reports its own crate version.

If a formal release PR produced only some of its GitHub Releases, finish creating the approved component releases by rerunning release planning. To retry delivery, open **Actions**, select **Component releases**, keep **Use workflow from** on `main`, and click **Run workflow**. Select one component and enter its existing stable tag. Recovery checks the entire batch recorded by the release commit, delivers it in dependency order, and advances `release` once it succeeds. Recover older pending batches first. Registry retries skip versions already published, and a desktop retry replaces its assets and checksums. If `main` has advanced past the tagged commit when recovery runs, npm's OIDC provenance records the current `main` workflow commit while publishing the tarball built from the tagged commit.

If a published crate is defective, yank that version on crates.io and release a fix under a new version. For npm, release a patched version and deprecate the affected version when appropriate. For desktop, mark the affected GitHub Release and move the Homebrew cask to the corrected desktop release after verifying its DMG.
