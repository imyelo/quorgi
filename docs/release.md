# Release guide

## Branches and tags

| Branch | Purpose |
| --- | --- |
| `dev` | Receives day-to-day feature and fix pull requests. |
| `main` | Receives release-ready merges from `dev`. Release Please opens formal release PRs here. |
| `release` | Points to the latest commit whose formal release batch finished delivery. Only the release workflow advances this branch. |
| `staging/<channel>` | Triggers downloadable prerelease builds of a development commit, such as `staging/preview` or `staging/beta`. |

Use `<component>-v<semver>` for each new tag. Component IDs come from the `component` field in [release-please-config.json](../release-please-config.json). The Rust component IDs are `rust-quorgi-core`, `rust-quorgi-providers`, `rust-quorgi`, `rust-quorgi-mcp`, and `rust-quorgi-cli`. The npm wrapper uses `npm-quorgi`, and the desktop app uses `desktop`. Each tag identifies that component at one source commit. Legacy tags such as `v0.2.2` continue to identify their original downloads.

## Publish a formal release

1. After release-ready changes land on `main`, open **Actions → Component releases → Run workflow**. Select the protected `main` branch, keep `release-please` selected, and leave the tag empty. Release Please opens or updates a PR with the affected components, versions, and changelogs.
2. Review the PR and merge it to approve the release.
3. Run the same workflow again on `main` with the same inputs. Release Please creates the approved component tags and GitHub Releases, and that run delivers their packages.

### What ships

| Change | Components in the release PR | Delivery |
| --- | --- | --- |
| Desktop UI change | Desktop | Build the desktop packages and attach them to the desktop release |
| npm wrapper change | npm `quorgi` | Publish the wrapper to npm |
| Compatible CLI change | `quorgi-cli` and desktop | Publish the crate and package the updated binary in the desktop app |
| Rust library change | That crate and its affected dependents | Publish the selected crates in dependency order, then deliver desktop when the bundled CLI changes |

Each crate stores its version in `crates/*/Cargo.toml`. The npm package uses `packages/esm/package.json`, and the desktop app uses `packages/desktop/mygo.json`. CI builds `quorgi-cli` and runs the npm wrapper's contract tests on every push and pull request. Update the wrapper or its compatibility requirements when the CLI interface changes.

For a release-worthy change to the root `Cargo.toml`, name the directly affected crates in the commit scope, for example `fix(quorgi-mcp): update the protocol dependency`. Separate multiple crate names with commas. With a generic scope, the planner uses the crate directories changed in the commit, or all five crates if only shared files changed. A release-worthy change to `Cargo.lock` alone rebuilds the CLI and its desktop bundle.

The first plan starts the five crates and the npm wrapper at their published version, `0.2.1`. The desktop app starts at `0.2.2`, the last legacy release with desktop assets. After the selected packages have shipped, CI fast-forwards `release` to their tagged commit. Merge `main` back into `dev` so the next development cycle starts with the released versions.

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

A Rust source archive also needs any local dependency whose code differs from the version on crates.io. The build includes those prerequisite crates, even if they changed in an earlier staging push. Shared packaging or toolchain changes can select every package. A retry uses the recorded selection for its run.

Use a channel such as `preview` or `beta`. Each package takes the next patch above its source baseline, followed by the channel and the staging build's run number. For example, a desktop baseline of `0.2.2` on `staging/preview` gives `desktop-v0.2.3-preview.12` on run 12. Rerunning the same build keeps the tag. The tag points to the staging commit, and the downloadable packages carry the generated version. Homebrew tracks formal desktop releases.

To build Rust from source, use the GitHub source archive for the tag. It includes the entire Cargo workspace and its path dependencies. Individual `.crate` archives contain a single crate, and their preview dependencies are available as sibling release assets.

## Configure GitHub before the first release

- Merge the workflow changes into `main` before the first staging push. The build reads its versioning helper from `main`, and GitHub loads the preview publisher from the default branch.
- Protect `main`, require reviewed PRs and passing CI, and enable **Allow GitHub Actions to create and approve pull requests** in the repository's Actions settings. The planner checks that GitHub reports `main` as protected.
- Protect the release tags from updates and deletion. Allow the release workflow to create tags matching `rust-*-v*`, `npm-quorgi-v*`, and `desktop-v*`.
- Seed `release` from the last formal release (initially `v0.2.2`). Protect it from deletion, force pushes, and direct developer updates. Permit the release workflow to fast-forward it.
- Review changes to the staging workflows before promoting them to `main`. The preview publisher runs from the repository's default branch via `workflow_run`, as described in [GitHub's workflow events reference](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#workflow_run). Keep the trusted publisher on that branch and limit who can update `staging/*`.
- Restrict the `crates-io`, `npm`, `macos-signing`, and `release-recovery` environments to the `main` branch. Put `CARGO_REGISTRY_TOKEN` in `crates-io` and `NPM_TOKEN` in `npm`, scoped to publishing their respective packages. Put Apple credentials in `macos-signing` as described below. Configure required reviewers for `release-recovery`.

To test release planning locally, run `npm ci --prefix .github/release-please --ignore-scripts`, then `npm test --prefix .github/release-please`. The tests exercise Release Please with the repository manifests and simulated GitHub history.

## Local desktop packaging

```bash
mise run release --check --desktop-platform darwin/universal
mise run release --desktop-platform darwin/universal
```

The first command prints the local packaging plan. The second builds the selected desktop target and signs its DMG with the `release` mise environment and local keychain. The resulting file is under `target/desktop/darwin-universal/`. Use the task below to sign a DMG you have already built.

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

- **macOS**: `Quorgi.app` and `quorgi-<version>-<arch>.dmg`, or `quorgi-<version>.dmg` for `darwin/universal`. Direct MyGo builds use ad-hoc signing. The release task signs the DMG separately.
- **Linux**: `quorgi` executable, `quorgi.desktop`, `quorgi.png`, `quorgi-<version>-linux-<arch>.tar.gz`, `install.sh`, `.deb`, `.rpm`, and `PKGBUILD`.

### Signing and notarization

The `[env]` table in [mise.release.toml](../mise.release.toml) defines two public release settings. `QUORGI_MACOS_SIGNING_IDENTITY` selects the Developer ID Application certificate, and `QUORGI_MACOS_NOTARY_PROFILE` names the keychain entry used by Apple's notary service. CI reads these two literal strings from the tagged commit. On your Mac, mise loads them when you select the `release` environment.

To use a different identity or profile on one machine, override the corresponding setting under `[env]` in the untracked `mise.release.local.toml`. An empty local profile selects signing without notarization. Keep the certificate's private key and the notarization credentials in Keychain. List available signing identities with `security find-identity -v -p codesigning`.

Set `KEY_ID` and `ISSUER_ID` to your App Store Connect key and issuer IDs. Store notarization credentials once under the effective profile name:

```bash
profile=$(mise -E release exec -- printenv QUORGI_MACOS_NOTARY_PROFILE)
xcrun notarytool store-credentials "$profile" \
	--key "$HOME/private_keys/AuthKey_${KEY_ID}.p8" \
	--key-id "$KEY_ID" --issuer "$ISSUER_ID"
```

An API key (team key, `Developer` role) is revocable on its own. An Apple ID app-specific password, by contrast, also unlocks iCloud and mail for that account. Download the `.p8` once from App Store Connect, keep it out of the repository, and delete local copies after storing the profile.

The difference is visible in Gatekeeper's verdict: `spctl -a -vv -t exec Quorgi.app` reports `source=Unnotarized Developer ID` until the ticket is stapled, and `accepted` after.

#### Sign an existing disk image on your Mac

With the Developer ID identity and notary profile set up as above, run:

```bash
mise -E release run sign-macos target/desktop/darwin-universal/quorgi-0.2.2.dmg
```

It signs the bundled CLI and app, notarizes and staples the app, then signs, notarizes, and staples the new DMG. It saves the result in `signed/` beside the input, with the original filename. An existing output file stops the task. To select another destination, pass its path as the second argument. Use `--skip-notarize` to skip notarization for one run.

For a manual desktop delivery, check out the approved desktop release tag before building. Attach the finished DMG under its release filename and update its entry in the same release's `SHA256SUMS.txt` using `shasum -a 256` on that final file. Preserve the checksums of the other assets.

#### CI signing credentials

Configure the signing certificate and password in the `macos-signing` environment for Developer ID signing. Add all three `MACOS_NOTARY_*` secrets for notarization. With all five secrets absent, CI publishes the original ad-hoc image. An incomplete credential group fails the release.

| Secret | Contents |
| --- | --- |
| `MACOS_SIGNING_CERTIFICATE` | base64 of the exported `.p12` Developer ID certificate |
| `MACOS_SIGNING_PASSWORD` | password of that `.p12` |
| `MACOS_NOTARY_KEY` | base64 of the `AuthKey_<key-id>.p8` App Store Connect API key |
| `MACOS_NOTARY_KEY_ID` | key ID of that API key (10 characters) |
| `MACOS_NOTARY_ISSUER` | issuer UUID shown above the key list in App Store Connect |

To rotate the API key in App Store Connect, open **Users and Access**, select **Integrations**, revoke the old key, and generate a new one. Replace the three `MACOS_NOTARY_*` secrets with the new key values. Revoking the key does not affect already notarized builds. Only future notarization submissions stop.

## Verify delivery

Check the versions listed in the approved release PR against the channels it selected. For crates, check each crate's version on crates.io. For npm, inspect `npm view quorgi@<version> version`. For desktop, download the packages and `SHA256SUMS.txt` from its component tag, then verify the checksum of the download. The bundled CLI reports its own crate version.

If a formal release PR produced only some of its GitHub Releases, finish creating the approved component releases by rerunning release planning. To retry delivery, open **Actions**, select **Component releases**, and click **Run workflow** on `main`. Select one component and enter its existing stable tag. Recovery checks the entire batch recorded by the release commit, delivers it in dependency order, and advances `release` once it succeeds. Recover older pending batches first. Registry retries skip versions already published, and a desktop retry replaces its assets and checksums.

If a published crate is defective, yank that version on crates.io and release a fix under a new version. For npm, release a patched version and deprecate the affected version when appropriate. For desktop, mark the affected GitHub Release and move the Homebrew cask to the corrected desktop release after verifying its DMG.
