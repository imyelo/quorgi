const assert = require('node:assert/strict');
const { readFileSync, existsSync } = require('node:fs');
const { resolve, posix } = require('node:path');
const test = require('node:test');
const { Errors, Manifest, setLogger } = require('release-please');
const { registerPlugins, registryBootstrapSha, desktopBootstrapSha } = require('./plugins.cjs');
const { stableHistory } = require('./stable-history.cjs');
const { Version } = require('release-please/build/src/version');
const { PatchVersionUpdate, MinorVersionUpdate } = require('release-please/build/src/versioning-strategy');
const { parseCargoManifest } = require('release-please/build/src/updaters/rust/common');

registerPlugins();
setLogger(Object.fromEntries(['info', 'warn', 'error', 'debug', 'trace'].map(name => [name, () => {}])));

const repositoryRoot = resolve(__dirname, '../..');
const config = JSON.parse(readFileSync(resolve(repositoryRoot, 'release-please-config.json')));
const baseline = JSON.parse(readFileSync(resolve(repositoryRoot, '.release-please-manifest.json')));
const desktopBaseline = desktopBootstrapSha;
assert.equal(config['bootstrap-sha'], registryBootstrapSha);

function patch(path) {
  return new PatchVersionUpdate().bump(Version.parse(baseline[path])).toString();
}

function minor(path) {
  return new MinorVersionUpdate().bump(Version.parse(baseline[path])).toString();
}

function commit(message, files, sha = 'a'.repeat(40)) {
  return { sha, message, files };
}

// Only the source-control transport is replaced. Release Please builds actual
// strategies, dependency graph, updates, changelogs and merged release PRs.
async function plan(commits, olderCommits = [], options = {}) {
  const history = [
    ...commits,
    commit('chore: desktop baseline', [], desktopBaseline),
    ...olderCommits,
    commit('chore: registry baseline', [], config['bootstrap-sha']),
  ];
  const scm = {
    repository: { owner: 'imyelo', repo: 'quorgi', defaultBranch: 'main' },
    async getFileContentsOnBranch(path) {
      const file = resolve(repositoryRoot, path);
      if (!existsSync(file)) throw new Errors.FileNotFoundError(path);
      const parsedContent = readFileSync(file, 'utf8');
      return { parsedContent, content: Buffer.from(parsedContent).toString('base64'), sha: 'fixture' };
    },
    async getFileJson(path) {
      return JSON.parse((await this.getFileContentsOnBranch(path)).parsedContent);
    },
    async findFilesByGlobAndRef(glob) { return [glob]; },
    async findFilesByFilenameAndRef(filename, ref, prefix = '') {
      const path = prefix ? `${prefix}/${filename}` : filename;
      return existsSync(resolve(repositoryRoot, path)) ? [path] : [];
    },
    async *releaseIterator() {
      yield* options.previewReleases || [];
      if (options.desktopReleased) {
        yield { tagName: `desktop-v${baseline['packages/desktop']}`, sha: desktopBaseline, notes: '' };
      }
      for (const path of options.releasedPaths || []) {
        yield { tagName: `${config.packages[path].component}-v${baseline[path]}`, sha: desktopBaseline, notes: '' };
      }
    },
    async *tagIterator() { yield* options.previewTags || []; },
    async *pullRequestIterator() {},
    async *mergeCommitIterator() { yield* history; },
    async commitsSince(branch, stop) {
      assert.ok(!options.desktopReleased, 'Component tags must replace the bootstrap fallback.');
      const commits = [];
      for (const current of history) {
        if (stop(current)) break;
        commits.push(current);
      }
      return commits;
    },
  };
  stableHistory(scm);
  const manifest = await Manifest.fromManifest(scm, 'main');
  const pullRequests = await manifest.buildPullRequests();
  const files = {};
  for (const pullRequest of pullRequests) {
    for (const update of pullRequest.updates) {
      const path = resolve(repositoryRoot, update.path);
      if (!existsSync(path) && !update.createIfMissing) continue;
      const content = files[update.path] ?? (existsSync(path) ? readFileSync(path, 'utf8') : '');
      files[update.path] = update.updater.updateContent(content);
    }
  }
  const versions = files['.release-please-manifest.json']
    ? JSON.parse(files['.release-please-manifest.json']) : baseline;
  const changed = Object.keys(versions).filter(path => versions[path] !== baseline[path]).sort();
  return { manifest, pullRequests, files, versions, changed, scm };
}

test('unchanged components produce no release', async () => {
  const result = await plan([]);
  assert.deepEqual(result.pullRequests, []);
  assert.deepEqual(result.changed, []);
});

test('desktop-only changes do not release CLI or npm', async () => {
  const result = await plan([commit('fix(desktop): resize the popup', ['packages/desktop/widget.go'])]);
  assert.deepEqual(result.changed, ['packages/desktop']);
  assert.equal(JSON.parse(result.files['packages/desktop/mygo.json']).version, patch('packages/desktop'));
});

test('npm-only changes do not release Rust or desktop', async () => {
  const result = await plan([commit('fix(esm): preserve spawn errors', ['packages/esm/src/index.ts'])]);
  assert.deepEqual(result.changed, ['packages/esm']);
  assert.equal(JSON.parse(result.files['packages/esm/package.json']).version, patch('packages/esm'));
  assert.equal(JSON.parse(result.files['packages/esm/package-lock.json']).version, patch('packages/esm'));
});

test('CLI changes release the CLI and its desktop bundle in one direction', async () => {
  const result = await plan([commit('fix(cli): preserve terminal width', ['crates/cli/src/main.rs'])]);
  assert.deepEqual(result.changed, ['crates/cli', 'packages/desktop']);
  assert.equal(result.versions['crates/cli'], patch('crates/cli'));
  assert.equal(result.versions['packages/desktop'], patch('packages/desktop'));
  assert.ok(result.files['packages/desktop/CHANGELOG.md'].includes(`bundle quorgi-cli ${patch('crates/cli')}`));
});

test('core changes propagate through real Rust dependencies and into desktop', async () => {
  const result = await plan([commit('fix(core): coordinate account refresh', ['crates/core/src/coordinator.rs'])]);
  assert.deepEqual(result.changed, [...Object.keys(baseline).filter(path => path.startsWith('crates/')), 'packages/desktop'].sort());
  const core = parseCargoManifest(result.files['crates/core/Cargo.toml']);
  assert.equal(core.package.version, patch('crates/core'));
  for (const [path, content] of Object.entries(result.files)) {
    if (!path.endsWith('/Cargo.toml')) continue;
    const cargo = parseCargoManifest(content);
    for (const kind of ['dependencies', 'dev-dependencies', 'build-dependencies']) {
      for (const dependency of Object.values(cargo[kind] || {})) {
        if (typeof dependency === 'object' && dependency.path?.startsWith('../')) {
          const dependencyPath = posix.normalize(posix.join(posix.dirname(path), dependency.path));
          assert.equal(dependency.version, result.versions[dependencyPath], `${path} ${dependency.path}`);
        }
      }
    }
  }
  assert.ok(result.files['Cargo.lock'].includes(`name = "quorgi-cli"\nversion = "${patch('crates/cli')}"`));
});

test('desktop keeps its own feature bump when CLI also changes', async () => {
  const result = await plan([
    commit('feat(desktop): add a settings tab', ['packages/desktop/settings.go']),
    commit('fix(cli): render a row', ['crates/cli/src/main.rs'], 'b'.repeat(40)),
  ]);
  assert.equal(result.versions['packages/desktop'], minor('packages/desktop'));
  assert.equal(result.versions['crates/cli'], patch('crates/cli'));
});

test('bootstrap excludes shipped desktop changes and preserves unreleased registry work', async () => {
  const desktop = await plan([], [commit('fix(desktop): already shipped', ['packages/desktop/widget.go'])]);
  assert.deepEqual(desktop.changed, []);
  const rust = await plan([], [commit('fix(cli): not yet published', ['crates/cli/src/main.rs'])]);
  assert.deepEqual(rust.changed, ['crates/cli', 'packages/desktop']);
});

test('component prefixes remain unambiguous across Rust, npm and desktop', async () => {
  const result = await plan([commit('fix(core): refresh account data', ['crates/core/src/coordinator.rs'])]);
  assert.equal(result.manifest.repositoryConfig['crates/api'].component, 'rust-quorgi');
  assert.equal(result.manifest.repositoryConfig['packages/esm'].component, 'npm-quorgi');
  assert.equal(result.manifest.repositoryConfig['packages/desktop'].component, 'desktop');
  assert.equal(result.pullRequests.length, 1);
  assert.match(result.pullRequests[0].body.toString(), /rust-quorgi-cli/);
});

test('desktop component tags replace the initial synchronized release baseline', async () => {
  const result = await plan(
    [commit('fix(desktop): resize the popup', ['packages/desktop/widget.go'])],
    [commit('fix(desktop): already shipped', ['packages/desktop/settings.go'])],
    { desktopReleased: true }
  );
  assert.deepEqual(result.changed, ['packages/desktop']);
  assert.match(result.files['packages/desktop/CHANGELOG.md'], /resize the popup/);
  assert.doesNotMatch(result.files['packages/desktop/CHANGELOG.md'], /already shipped/);
});

test('scoped root manifest changes release named crates and their consumers', async () => {
  const result = await plan([commit('fix(quorgi-mcp): update its shared dependency', ['Cargo.toml'])]);
  assert.deepEqual(result.changed, ['crates/cli', 'crates/mcp', 'packages/desktop']);
});

test('root-only performance changes follow the component release strategy', async () => {
  const result = await plan([commit('perf(quorgi-cli): optimize binary dependencies', ['Cargo.toml'])]);
  assert.deepEqual(result.changed, ['crates/cli', 'packages/desktop']);
});

test('multiple root scopes remain independent and preserve mixed component changes', async () => {
  const result = await plan([commit('fix(quorgi-cli,quorgi-mcp): update shared dependencies', [
    'Cargo.toml', 'packages/esm/src/index.ts',
  ])]);
  assert.deepEqual(result.changed, ['crates/cli', 'crates/mcp', 'packages/desktop', 'packages/esm']);
});

test('unscoped root manifests conservatively release all Rust consumers', async () => {
  const result = await plan([commit('fix(deps): update shared Rust dependencies', ['Cargo.toml'])]);
  assert.deepEqual(result.changed, [...Object.keys(baseline).filter(path => path.startsWith('crates/')), 'packages/desktop'].sort());
});

test('root lockfile-only changes release only the executable and its desktop bundle', async () => {
  const result = await plan([commit('fix(deps): update resolved dependency', ['Cargo.lock'])]);
  assert.deepEqual(result.changed, ['crates/cli', 'packages/desktop']);
});

test('mixed historical Rust changes use their directly touched crate paths', async () => {
  const result = await plan([], [commit('feat(settings): configure account refresh', [
    'Cargo.toml', 'crates/cli/src/main.rs', 'packages/desktop/settings.go',
  ])]);
  assert.deepEqual(result.changed, ['crates/cli', 'packages/desktop']);
});

test('generated release chores do not recursively release root Cargo changes', async () => {
  const result = await plan([commit('chore(main): release main', [
    'Cargo.toml', 'Cargo.lock', 'crates/core/Cargo.toml', '.release-please-manifest.json',
  ])]);
  assert.deepEqual(result.changed, []);
});

test('root changes respect each named component release boundary', async () => {
  const result = await plan([], [commit('fix(quorgi-mcp): already released dependency', ['Cargo.toml'])], {
    releasedPaths: ['crates/mcp'],
  });
  assert.deepEqual(result.changed, []);
});

test('upstream stable planning ignores preview releases and tag backfill', async () => {
  const records = Object.keys(baseline).map(path => ({
    tagName: `${config.packages[path].component}-v${patch(path)}-preview.123`,
    sha: 'f'.repeat(40),
  }));
  const result = await plan([commit('fix(cli): preserve terminal width', ['crates/cli/src/main.rs'])], [], {
    previewReleases: records,
    previewTags: records.map(record => ({ name: record.tagName, sha: record.sha })),
  });
  assert.deepEqual(result.changed, ['crates/cli', 'packages/desktop']);
  assert.equal(result.versions['crates/cli'], patch('crates/cli'));
  assert.equal(result.versions['packages/desktop'], patch('packages/desktop'));
});

test('merged upstream release PR produces exact component tags, versions and source SHA', async () => {
  const result = await plan([commit('fix(core): refresh account data', ['crates/core/src/coordinator.rs'])]);
  const source = result.pullRequests[0];
  const mergeSha = 'c'.repeat(40);
  const merged = {
    headBranchName: source.headRefName,
    baseBranchName: 'main',
    number: 42,
    mergeCommitOid: mergeSha,
    sha: mergeSha,
    title: source.title.toString(),
    body: source.body.toString(),
    labels: ['autorelease: pending'],
    files: Object.keys(result.files),
  };
  result.scm.pullRequestIterator = async function* () { yield merged; };
  const originalRead = result.scm.getFileContentsOnBranch.bind(result.scm);
  result.scm.getFileContentsOnBranch = async path => {
    if (!(path in result.files)) return originalRead(path);
    const parsedContent = result.files[path];
    return { parsedContent, content: Buffer.from(parsedContent).toString('base64'), sha: mergeSha };
  };
  const manifest = await Manifest.fromManifest(result.scm, 'main');
  const releases = await manifest.buildReleases();
  const actual = releases.map(release => ({
    path: release.path, version: release.tag.version.toString(), tag: release.tag.toString(), sha: release.sha,
  })).sort((a, b) => a.path.localeCompare(b.path));
  const expected = result.changed.map(path => ({
    path,
    version: result.versions[path],
    tag: `${config.packages[path].component}-v${result.versions[path]}`,
    sha: mergeSha,
  })).sort((a, b) => a.path.localeCompare(b.path));
  assert.deepEqual(actual, expected);
});
