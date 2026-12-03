const { registerPlugin } = require('release-please');
const { ManifestPlugin } = require('release-please/build/src/plugin');
const { parseConventionalCommits } = require('release-please/build/src/commit');
const { ReleasePleaseManifest } = require('release-please/build/src/updaters/release-please-manifest');
const { parseCargoManifest } = require('release-please/build/src/updaters/rust/common');

const desktopPath = 'packages/desktop';
const cliPath = 'crates/cli';
// Migration baselines for releases that predate independent component tags.
const registryBootstrapSha = 'c7db82c872431f878f1496a15c4791bc38ac7757';
const desktopBootstrapSha = '482d6fddddeb27914d765da134febba37c6164bc';

class RootCargo extends ManifestPlugin {
  constructor(options) {
    super(options.github, options.targetBranch, options.repositoryConfig, options.logger);
    this.initialSha = registryBootstrapSha;
  }

  async preconfigure(strategies, commitsByPath, releasesByPath) {
    const rustPaths = Object.keys(this.repositoryConfig).filter(
      path => this.repositoryConfig[path].releaseType === 'rust'
    );
    const pathsByName = new Map();
    for (const path of rustPaths) {
      const file = await this.github.getFileContentsOnBranch(`${path}/Cargo.toml`, this.targetBranch);
      pathsByName.set(parseCargoManifest(file.parsedContent).package.name, path);
    }
    const boundaries = new Map(rustPaths.map(path => [
      path, releasesByPath[path]?.sha || this.initialSha,
    ]));
    const pending = new Set(rustPaths);
    for await (const commit of this.github.mergeCommitIterator(this.targetBranch, { backfillFiles: true })) {
      for (const path of pending) {
        if (commit.sha === boundaries.get(path)) pending.delete(path);
      }
      if (pending.size === 0) break;
      if (!commit.files?.some(file => file === 'Cargo.toml' || file === 'Cargo.lock')) continue;
      const parsed = parseConventionalCommits([commit]);
      // The component strategy decides which Conventional Commits merit a release.
      if (!parsed.length) continue;

      let targets;
      if (commit.files.includes('Cargo.toml')) {
        const scoped = parsed.flatMap(change => (change.scope || '').split(',').map(name => name.trim()));
        targets = scoped.filter(name => pathsByName.has(name)).map(name => pathsByName.get(name));
        if (targets.length === 0) {
          targets = rustPaths.filter(path => commit.files.some(file => file.startsWith(`${path}/`)));
        }
        if (targets.length === 0) {
          targets = rustPaths;
        }
      } else {
        // A root lockfile selects the executable's resolved dependencies.
        targets = [cliPath];
      }
      for (const path of new Set(targets)) {
        if (pending.has(path) && !commitsByPath[path].some(existing => existing.sha === commit.sha)) {
          commitsByPath[path].push(commit);
        }
      }
    }
    if (pending.size > 0) throw new Error('Rust release baseline is missing from main history.');
    return strategies;
  }
}

// Run after cargo-workspace so indirect CLI changes also rebuild the bundled CLI.
class DesktopBundle extends ManifestPlugin {
  constructor(options) {
    super(options.github, options.targetBranch, options.repositoryConfig, options.logger);
    this.initialSha = desktopBootstrapSha;
    this.manifestPath = options.manifestPath;
  }

  async preconfigure(strategies, commitsByPath, releasesByPath) {
    this.strategy = strategies[desktopPath];
    this.release = releasesByPath[desktopPath];
    // The desktop shipped once after the last registry release. Once component
    // tags exist, the upstream manifest uses their independent release history.
    if (!this.release?.sha && this.initialSha) {
      let foundBaseline = false;
      const commits = await this.github.commitsSince(
        this.targetBranch,
        commit => {
          foundBaseline = commit.sha === this.initialSha;
          return foundBaseline;
        }
      );
      if (!foundBaseline) throw new Error('Desktop bootstrap commit is missing from main history.');
      const deliveredAfter = new Set(commits.map(commit => commit.sha));
      commitsByPath[desktopPath] = commitsByPath[desktopPath].filter(
        commit => deliveredAfter.has(commit.sha)
      );
    }
    this.commits = commitsByPath[desktopPath];
    return strategies;
  }

  async run(candidates) {
    const cli = candidates.find(candidate => candidate.path === cliPath);
    if (!cli) return candidates;

    const commits = parseConventionalCommits([
      ...this.commits,
      {
        sha: '',
        message: `fix(deps): bundle quorgi-cli ${cli.pullRequest.version}`,
        files: [],
      },
    ]);
    const pullRequest = await this.strategy.buildReleasePullRequest(
      commits, this.release, false, ['autorelease: pending']
    );
    if (!pullRequest?.version) throw new Error('A CLI release must produce a desktop release.');
    pullRequest.updates.push({
      path: this.manifestPath,
      createIfMissing: false,
      updater: new ReleasePleaseManifest({
        version: pullRequest.version,
        versionsMap: new Map([[desktopPath, pullRequest.version]]),
      }),
    });
    return [
      ...candidates.filter(candidate => candidate.path !== desktopPath),
      { path: desktopPath, config: this.repositoryConfig[desktopPath], pullRequest },
    ];
  }
}

function registerPlugins() {
  registerPlugin('root-cargo', options => new RootCargo(options));
  registerPlugin('desktop-bundle', options => new DesktopBundle(options));
}

module.exports = { registerPlugins, registryBootstrapSha, desktopBootstrapSha };
