const assert = require('node:assert/strict');
const { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, unlinkSync, writeFileSync } = require('node:fs');
const { tmpdir } = require('node:os');
const { dirname, join, resolve, posix } = require('node:path');
const test = require('node:test');
const { execFileSync } = require('node:child_process');
const { Version } = require('release-please/build/src/version');
const { parseCargoManifest, parseCargoLockfile } = require('release-please/build/src/updaters/rust/common');
const { TagName } = require('release-please/build/src/util/tag-name');
const { preparePreview } = require('./preview.cjs');
const { stableHistory, requireStableManifest } = require('./stable-history.cjs');

const repositoryRoot = resolve(__dirname, '../..');
const files = [
  'release-please-config.json', '.release-please-manifest.json', 'Cargo.lock',
  ...['core', 'providers', 'api', 'mcp', 'cli'].map(name => `crates/${name}/Cargo.toml`),
  'packages/esm/package.json', 'packages/esm/package-lock.json', 'packages/desktop/mygo.json',
];

function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'quorgi-preview-test-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  for (const file of files) {
    mkdirSync(dirname(join(root, file)), { recursive: true });
    copyFileSync(join(repositoryRoot, file), join(root, file));
  }
  return root;
}

function preview(root, overrides = {}) {
  return preparePreview({ root, ref: 'staging/preview', runNumber: '123', sha: 'a'.repeat(40), ...overrides });
}

function read(root, file) { return readFileSync(join(root, file), 'utf8'); }

test('the workflow entry point writes the same records to stdout and GitHub outputs', t => {
  const root = fixture(t);
  const output = join(root, 'github-output');
  const stdout = execFileSync(process.execPath, [
    join(__dirname, 'prepare-preview.cjs'), '--root', root,
    '--ref', 'staging/preview', '--run-number', '123', '--sha', 'a'.repeat(40),
    '--paths', JSON.stringify(['packages/desktop']),
  ], { encoding: 'utf8', env: { ...process.env, GITHUB_OUTPUT: output } });
  const records = JSON.parse(stdout);
  assert.deepEqual(records, preview(root, { paths: ['packages/desktop'] }));
  assert.equal(readFileSync(output, 'utf8'), `components=${JSON.stringify(records)}\n`);
});

test('previews rewrite all seven versions, dependency requirements and lockfiles', t => {
  const root = fixture(t);
  const stable = read(root, '.release-please-manifest.json');
  const components = preview(root);
  const byPath = new Map(components.map(component => [component.path, component]));
  assert.equal(components.length, 7);
  for (const component of components) {
    assert.equal(component.tag_name, `${component.component}-v${component.version}`);
    assert.equal(Version.parse(component.version).preRelease, 'preview.123');
    assert.equal(Version.parse(component.version).compare(Version.parse(JSON.parse(stable)[component.path])), 1);
    if (!component.path.startsWith('crates/')) continue;
    const manifest = parseCargoManifest(read(root, `${component.path}/Cargo.toml`));
    assert.equal(manifest.package.version, component.version);
    for (const kind of ['dependencies', 'dev-dependencies', 'build-dependencies']) {
      for (const dependency of Object.values(manifest[kind] || {})) {
        if (typeof dependency !== 'object' || !dependency.path) continue;
        const path = posix.normalize(posix.join(component.path, dependency.path));
        assert.equal(dependency.version, byPath.get(path).version);
      }
    }
  }
  const lock = parseCargoLockfile(read(root, 'Cargo.lock'));
  for (const component of components.filter(component => component.path.startsWith('crates/'))) {
    const name = parseCargoManifest(read(root, `${component.path}/Cargo.toml`)).package.name;
    assert.equal(lock.package.find(pkg => pkg.name === name).version, component.version);
  }
  const npmVersion = byPath.get('packages/esm').version;
  assert.equal(JSON.parse(read(root, 'packages/esm/package.json')).version, npmVersion);
  const npmLock = JSON.parse(read(root, 'packages/esm/package-lock.json'));
  assert.equal(npmLock.version, npmVersion);
  assert.equal(npmLock.packages[''].version, npmVersion);
  assert.equal(JSON.parse(read(root, 'packages/desktop/mygo.json')).version, byPath.get('packages/desktop').version);
  assert.equal(read(root, '.release-please-manifest.json'), stable);
});

test('preview retries retain versions and another run gets distinct tags', t => {
  const root = fixture(t);
  const first = preview(root);
  const snapshot = files.map(file => read(root, file));
  assert.deepEqual(preview(root), first);
  assert.deepEqual(files.map(file => read(root, file)), snapshot);
  const next = preview(root, { runNumber: '124' });
  assert.ok(next.every((component, index) => component.version === first[index].version.replace(/\.123$/, '.124')));
});

test('an empty component selection is a byte-for-byte no-op', t => {
  const root = fixture(t);
  const snapshot = files.map(file => read(root, file));
  assert.deepEqual(preview(root, { paths: [] }), []);
  assert.deepEqual(files.map(file => read(root, file)), snapshot);
});

test('desktop-only preparation preserves the source CLI and npm package', t => {
  const root = fixture(t);
  const snapshot = new Map(files.map(file => [file, read(root, file)]));
  const result = preview(root, { paths: ['packages/desktop'] });
  assert.deepEqual(result.map(component => component.path), ['packages/desktop']);
  for (const [file, content] of snapshot) {
    if (file !== 'packages/desktop/mygo.json') assert.equal(read(root, file), content, file);
  }
});

test('npm-only preparation preserves every Rust and desktop source manifest', t => {
  const root = fixture(t);
  const snapshot = new Map(files.map(file => [file, read(root, file)]));
  const result = preview(root, { paths: ['packages/esm'] });
  assert.deepEqual(result.map(component => component.path), ['packages/esm']);
  for (const [file, content] of snapshot) {
    if (!file.startsWith('packages/esm/')) assert.equal(read(root, file), content, file);
  }
});

test('a Rust subset stamps selected crates and updates only their local requirements', t => {
  for (const paths of [['crates/core'], ['crates/providers'], ['crates/cli', 'crates/mcp']]) {
    const root = fixture(t);
    const originals = new Map(files.map(file => [file, read(root, file)]));
    const result = preview(root, { paths });
    const selected = new Map(result.map(component => [component.path, component.version]));
    assert.deepEqual(new Set(selected.keys()), new Set(paths));
    for (const file of files.filter(file => file.startsWith('crates/'))) {
      const path = posix.dirname(file);
      const manifest = parseCargoManifest(read(root, file));
      const original = parseCargoManifest(originals.get(file));
      assert.equal(manifest.package.version, selected.get(path) || original.package.version);
      for (const kind of ['dependencies', 'dev-dependencies', 'build-dependencies']) {
        for (const [name, dependency] of Object.entries(manifest[kind] || {})) {
          if (typeof dependency !== 'object' || !dependency.path) continue;
          const dependencyPath = posix.normalize(posix.join(path, dependency.path));
          assert.equal(dependency.version, selected.get(dependencyPath) || original[kind][name].version);
        }
      }
    }
    const lock = parseCargoLockfile(read(root, 'Cargo.lock'));
    const originalLock = parseCargoLockfile(originals.get('Cargo.lock'));
    for (const [index, pkg] of lock.package.entries()) {
      const component = result.find(component => parseCargoManifest(read(root, `${component.path}/Cargo.toml`)).package.name === pkg.name);
      const original = originalLock.package[index];
      assert.equal(pkg.version, component?.version || original.version);
    }
    assert.equal(read(root, 'packages/esm/package.json'), originals.get('packages/esm/package.json'));
    assert.equal(read(root, 'packages/desktop/mygo.json'), originals.get('packages/desktop/mygo.json'));
  }
});

test('preview bases preserve independent source component versions', t => {
  const root = fixture(t);
  const before = parseCargoManifest(read(root, 'crates/core/Cargo.toml')).package.version;
  const base = Version.parse(before);
  const newer = `${base.major + 2}.7.9`;
  writeFileSync(join(root, 'crates/core/Cargo.toml'), read(root, 'crates/core/Cargo.toml').replace(`version = "${before}"`, `version = "${newer}"`));
  const result = preview(root, { ref: 'staging/beta' });
  assert.equal(result.find(component => component.path === 'crates/core').version, `${base.major + 2}.7.10-beta.123`);
  assert.notEqual(result.find(component => component.path === 'crates/cli').version, `${base.major + 2}.7.10-beta.123`);
});

test('source component configuration cannot replace trusted release identities', t => {
  const root = fixture(t);
  const config = JSON.parse(read(root, 'release-please-config.json'));
  config.packages['crates/cli'].component = 'untrusted-destination';
  writeFileSync(join(root, 'release-please-config.json'), JSON.stringify(config));
  const cli = preview(root).find(component => component.path === 'crates/cli');
  assert.equal(cli.component, 'rust-quorgi-cli');
  assert.ok(cli.tag_name.startsWith('rust-quorgi-cli-v'));
});

test('invalid preview inputs leave the disposable source tree intact', t => {
  const root = fixture(t);
  const snapshot = files.map(file => read(root, file));
  for (const overrides of [
    { ref: 'main' }, { ref: 'staging/foo/bar' }, { ref: 'staging/01' },
    { ref: 'staging/preview\nother' }, { runNumber: '0' }, { runNumber: '001' },
    { sha: 'main' },
    { paths: ['unknown'] }, { paths: ['crates/core', 'crates/core'] }, { paths: {} },
  ]) assert.throws(() => preview(root, overrides));
  assert.deepEqual(files.map(file => read(root, file)), snapshot);
});

test('untrusted manifest symlinks cannot write outside the source checkout', t => {
  const root = fixture(t);
  const outside = mkdtempSync(join(tmpdir(), 'quorgi-preview-outside-'));
  t.after(() => rmSync(outside, { recursive: true, force: true }));
  const original = read(root, 'crates/core/Cargo.toml');
  const target = join(outside, 'Cargo.toml');
  writeFileSync(target, original);
  unlinkSync(join(root, 'crates/core/Cargo.toml'));
  symlinkSync(target, join(root, 'crates/core/Cargo.toml'));
  assert.throws(() => preview(root), /regular files inside/);
  assert.equal(readFileSync(target, 'utf8'), original);
});

test('stable history excludes preview tags and draft or prerelease releases', async () => {
  const stable = { tagName: 'rust-quorgi-cli-v1.2.3', sha: 'a'.repeat(40) };
  let created = 0;
  const scm = stableHistory({
    async *releaseIterator() {
      yield { tagName: 'rust-quorgi-cli-v9.0.0-preview.123' };
      yield { ...stable, draft: true };
      yield { ...stable, prerelease: true };
      yield stable;
    },
    async *tagIterator() {
      yield { name: 'desktop-v9.0.0-beta.123' };
      yield { name: 'desktop-v1.2.3' };
    },
    async createRelease() { created++; },
  });
  assert.deepEqual(await Array.fromAsync(scm.releaseIterator()), [stable]);
  assert.deepEqual(await Array.fromAsync(scm.tagIterator()), [{ name: 'desktop-v1.2.3' }]);
  await assert.rejects(scm.createRelease({ tag: TagName.parse('desktop-v1.2.4-preview.123') }));
  await assert.rejects(scm.createRelease({ tag: TagName.parse('desktop-v1.2.4') }, { prerelease: true }));
  assert.equal(created, 0);
  assert.throws(() => requireStableManifest({ releasedVersions: { desktop: Version.parse('1.2.4-preview.123') } }));
});

test('stable search limits count stable results after filtering many previews', async () => {
  const stableReleases = ['rust-quorgi-cli-v1.2.3', 'desktop-v1.2.3'];
  const scm = stableHistory({
    async *releaseIterator(options) {
      assert.equal(options.maxResults, undefined);
      for (let number = 1; number <= 50; number++) yield { tagName: `desktop-v9.0.0-preview.${number}` };
      for (const tagName of stableReleases) yield { tagName };
    },
    async *tagIterator(options) {
      assert.equal(options.maxResults, undefined);
      for (let number = 1; number <= 50; number++) yield { name: `desktop-v9.0.0-preview.${number}` };
      for (const name of stableReleases) yield { name };
    },
  });
  assert.deepEqual(await Array.fromAsync(scm.releaseIterator({ maxResults: 1 })), [{ tagName: stableReleases[0] }]);
  assert.deepEqual(await Array.fromAsync(scm.tagIterator({ maxResults: 1 })), [{ name: stableReleases[0] }]);
});
