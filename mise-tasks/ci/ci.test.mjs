import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import {
  appendFileSync,
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  unlinkSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, posix, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import * as lib from './lib.mjs';
import * as stable from './stable.mjs';
import * as staging from './staging.mjs';

const CI_DIR = dirname(fileURLToPath(import.meta.url));
const STAGING_CLI = join(CI_DIR, 'staging.mjs');

const PREVIEW_FILES = [
  'release-please-config.json',
  '.release-please-manifest.json',
  'Cargo.lock',
  ...[...lib.RUST_PATHS].map(path => `${path}/Cargo.toml`),
  'packages/esm/package.json',
  'packages/esm/package-lock.json',
  'packages/desktop/mygo.json',
];

function manifestFixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'quorgi-manifest-test-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  for (const file of PREVIEW_FILES) {
    mkdirSync(dirname(join(root, file)), { recursive: true });
    copyFileSync(join(lib.ROOT, file), join(root, file));
  }
  return root;
}

test('release-please-config.json uses only official upstream plugins and valid bootstrap SHA', () => {
  const config = JSON.parse(readFileSync(join(lib.ROOT, 'release-please-config.json'), 'utf8'));
  assert.deepEqual(config.plugins, [{ type: 'cargo-workspace', merge: false }]);
  assert.match(config['bootstrap-sha'], /^[0-9a-f]{40}$/);
  assert.equal(Object.keys(config.packages).length, 7);
});

test('stable: collectActionReleases, planDelivery, signing identity validation, and branch fast-forward', t => {
  assert.deepEqual(stable.collectActionReleases({ releases_created: 'false' }), []);
  const sha = 'a'.repeat(40);
  const records = stable.collectActionReleases({
    releases_created: 'true',
    paths_released: JSON.stringify(['packages/esm', 'crates/cli', 'crates/core']),
    'packages/esm--tag_name': 'npm-quorgi-v0.2.2',
    'packages/esm--version': '0.2.2',
    'packages/esm--sha': sha,
    'crates/cli--tag_name': 'rust-quorgi-cli-v0.2.2',
    'crates/cli--version': '0.2.2',
    'crates/cli--sha': sha,
    'crates/core--tag_name': 'rust-quorgi-core-v0.2.2',
    'crates/core--version': '0.2.2',
    'crates/core--sha': sha,
  });
  const plan = stable.planDelivery(records);
  assert.equal(plan.sha, sha);
  assert.deepEqual(plan.rust.map(r => r.path), ['crates/core', 'crates/cli']);
  assert.equal(plan.npm.version, '0.2.2');
  assert.equal(plan.desktop, null);

  assert.equal(
    stable.desktopSigningIdentity('[env]\nQUORGI_MACOS_SIGNING_IDENTITY = "Developer ID"\n'),
    'Developer ID'
  );
  for (const bad of ['"bad\\nvalue"', '12', '""']) {
    assert.throws(
      () => stable.desktopSigningIdentity(`[env]\nQUORGI_MACOS_SIGNING_IDENTITY = ${bad}\n`),
      /single-line literal string/
    );
  }

  // Fast-forward check against real git history
  const dir = mkdtempSync(join(tmpdir(), 'quorgi-advance-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const git = (...args) => execFileSync('git', args, { cwd: dir, encoding: 'utf8' }).trim();
  git('init', '-q');
  git('config', 'user.email', 'test@example.invalid');
  git('config', 'user.name', 'Test');
  git('config', 'commit.gpgsign', 'false');
  git('commit', '--allow-empty', '-qm', 'c1');
  const c1 = git('rev-parse', 'HEAD');
  git('commit', '--allow-empty', '-qm', 'c2');
  const c2 = git('rev-parse', 'HEAD');
  git('update-ref', 'refs/remotes/origin/release', c1);

  const ghCalls = [];
  process.env.GH_REPO = 'imyelo/quorgi';
  stable.advanceReleaseBranch(dir, c2, { gh: (...args) => ghCalls.push(args) });
  assert.equal(ghCalls.length, 1);
  assert.ok(ghCalls[0].includes('force=false'));

  // Older recovery does not move release backwards
  git('update-ref', 'refs/remotes/origin/release', c2);
  stable.advanceReleaseBranch(dir, c1, { gh: () => assert.fail('should not mutate') });
});

test('stable: publishRust and publishNpm enforce dependency order, idempotency, yank guard, and provenance', async () => {
  const npmManifest = JSON.parse(readFileSync(join(lib.ROOT, 'packages/esm/package.json'), 'utf8'));
  assert.deepEqual(npmManifest.publishConfig, { access: 'public', provenance: true });
  assert.equal(npmManifest.repository?.url, 'git+https://github.com/imyelo/quorgi.git');

  const sha = 'b'.repeat(40);
  const rustRecords = [
    { path: 'crates/cli', tag_name: 'rust-quorgi-cli-v0.2.2', version: '0.2.2', sha },
    { path: 'crates/core', tag_name: 'rust-quorgi-core-v0.2.2', version: '0.2.2', sha },
    { path: 'crates/api', tag_name: 'rust-quorgi-v0.2.2', version: '0.2.2', sha },
  ];
  const cargoCalls = [];
  await stable.publishRust(lib.ROOT, rustRecords, {
    fetchStatus: async url => (url.endsWith('/quorgi-core/0.2.2') ? { version: { yanked: false } } : null),
    spawn: (cmd, args, options) => {
      cargoCalls.push({ cmd, args, cwd: options?.cwd });
      return { status: 0 };
    },
  });
  assert.deepEqual(cargoCalls, [
    {
      cmd: 'cargo',
      args: ['publish', '--locked', '--no-verify', '--manifest-path', 'crates/api/Cargo.toml'],
      cwd: lib.ROOT,
    },
    {
      cmd: 'cargo',
      args: ['publish', '--locked', '--no-verify', '--manifest-path', 'crates/cli/Cargo.toml'],
      cwd: lib.ROOT,
    },
  ]);

  await assert.rejects(
    () =>
      stable.publishRust(lib.ROOT, [rustRecords[1]], {
        fetchStatus: async () => ({ version: { yanked: true } }),
        spawn: () => assert.fail('should not publish over a yanked version'),
      }),
    /quorgi-core 0\.2\.2 is yanked/
  );

  await assert.rejects(
    () =>
      stable.publishRust(lib.ROOT, [rustRecords[2]], {
        fetchStatus: async () => null,
        spawn: () => ({ status: 1 }),
      }),
    /cargo publish failed for quorgi/
  );

  const npmRecord = { path: 'packages/esm', tag_name: 'npm-quorgi-v0.2.2', version: '0.2.2', sha };
  await stable.publishNpm('/tmp/npm-pkg', npmRecord, {
    fetchStatus: async () => ({ version: '0.2.2' }),
    spawn: () => assert.fail('should skip already published npm version'),
  });

  const npmCalls = [];
  await stable.publishNpm('/tmp/npm-pkg', npmRecord, {
    fetchStatus: async () => null,
    spawn: (cmd, args) => {
      npmCalls.push({ cmd, args });
      return { status: 0 };
    },
  });
  assert.deepEqual(npmCalls, [
    {
      cmd: 'npm',
      args: ['publish', resolve('/tmp/npm-pkg', 'quorgi-0.2.2.tgz'), '--provenance', '--ignore-scripts', '--access', 'public'],
    },
  ]);

  await assert.rejects(
    () =>
      stable.publishNpm('/tmp/npm-pkg', npmRecord, {
        fetchStatus: async () => null,
        spawn: () => ({ status: 1 }),
      }),
    /npm publish failed/
  );
});

test('staging: preparePreview stamps manifests, local path deps, and lockfiles cleanly', t => {
  const root = manifestFixture(t);
  const stableManifest = readFileSync(join(root, '.release-please-manifest.json'), 'utf8');
  const sha = 'a'.repeat(40);
  const components = staging.preparePreview({ root, ref: 'staging/preview', runNumber: '123', sha });
  const byPath = new Map(components.map(item => [item.path, item]));
  assert.equal(components.length, 7);

  for (const item of components) {
    assert.equal(item.tag_name, `${item.component}-v${item.version}`);
    assert.match(item.version, /-preview\.123$/);
    if (!lib.RUST_PATHS.has(item.path)) continue;
    const cargoText = readFileSync(join(root, `${item.path}/Cargo.toml`), 'utf8');
    assert.equal(lib.parseCargoPackage(cargoText).version, item.version);
    for (const line of cargoText.split('\n')) {
      const dep = /^\s*([A-Za-z0-9_-]+)\s*=\s*\{.*path\s*=\s*"([^"]+)".*version\s*=\s*"([^"]+)"/.exec(line);
      if (!dep) continue;
      const depPath = posix.normalize(posix.join(item.path, dep[2]));
      assert.equal(dep[3], byPath.get(depPath).version);
    }
  }

  const lockText = readFileSync(join(root, 'Cargo.lock'), 'utf8');
  for (const item of components.filter(c => lib.RUST_PATHS.has(c.path))) {
    assert.ok(lockText.includes(`name = "${lib.crateName(item.path)}"\nversion = "${item.version}"`));
  }
  assert.equal(readFileSync(join(root, '.release-please-manifest.json'), 'utf8'), stableManifest);

  // Symlink escape protection
  const outside = mkdtempSync(join(tmpdir(), 'quorgi-outside-'));
  t.after(() => rmSync(outside, { recursive: true, force: true }));
  writeFileSync(join(outside, 'Cargo.toml'), '[package]\nname = "quorgi-core"\nversion = "0.2.1"\n');
  unlinkSync(join(root, 'crates/core/Cargo.toml'));
  symlinkSync(join(outside, 'Cargo.toml'), join(root, 'crates/core/Cargo.toml'));
  assert.throws(
    () => staging.preparePreview({ root, ref: 'staging/preview', runNumber: '5', sha }),
    /regular files inside/
  );
});

test('staging: real mise graph selects affected preview components and ignores non-package files', t => {
  const directory = mkdtempSync(join(tmpdir(), 'quorgi-mise-select-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const root = join(directory, 'source');
  mkdirSync(root);

  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.startsWith('MISE_')));
  Object.assign(env, {
    MISE_CONFIG_DIR: join(directory, 'config'),
    MISE_DATA_DIR: join(directory, 'data'),
    MISE_CACHE_DIR: join(directory, 'cache'),
    MISE_STATE_DIR: join(directory, 'state'),
    MISE_AUTO_INSTALL: 'false',
    MISE_TRUSTED_CONFIG_PATHS: join(root, 'mise.toml'),
  });

  const git = (...args) =>
    execFileSync('git', ['-C', root, ...args], { env, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
  git('init', '--quiet');
  git('config', 'user.name', 'Preview test');
  git('config', 'user.email', 'preview@example.invalid');
  git('config', 'commit.gpgsign', 'false');
  git('config', 'tag.gpgsign', 'false');

  for (const filename of [
    'mise.toml',
    '.release-please-manifest.json',
    'Cargo.toml',
    'Cargo.lock',
    ...[...lib.RUST_PATHS].map(p => `${p}/Cargo.toml`),
    'packages/esm/package.json',
    'packages/esm/package-lock.json',
    'packages/desktop/go.mod',
    'packages/desktop/mygo.json',
  ]) {
    mkdirSync(dirname(join(root, filename)), { recursive: true });
    copyFileSync(join(lib.ROOT, filename), join(root, filename));
  }

  const commit = (...filenames) => {
    for (const filename of filenames) {
      const target = join(root, filename);
      mkdirSync(dirname(target), { recursive: true });
      appendFileSync(target, '# changed\n');
    }
    git('add', '-f', '.');
    git('commit', '--quiet', '-m', 'test: change');
    return git('rev-parse', 'HEAD');
  };

  const stableSha = commit();
  const versions = JSON.parse(readFileSync(join(lib.ROOT, '.release-please-manifest.json'), 'utf8'));
  for (const path of lib.RUST_PATHS) {
    git('tag', `${lib.COMPONENTS[path]}-v${versions[path]}`);
  }

  const select = (before, mainRef = stableSha) =>
    new Set(
      JSON.parse(
        execFileSync(process.execPath, [STAGING_CLI, 'select', root, before, mainRef], {
          cwd: directory,
          env,
          encoding: 'utf8',
        })
      )
    );

  for (const [path, expected] of [
    ['docs/release.md', new Set()],
    ['.gitignore', new Set()],
    ['.github/workflows/ci.yml', new Set()],
    ['mise-tasks/ci/ci.test.mjs', new Set()],
    ['mise-tasks/ci/staging.mjs', new Set(lib.COMPONENT_PATHS)],
    ['packages/desktop/view.go', new Set(['packages/desktop'])],
    ['packages/esm/src/index.ts', new Set(['packages/esm'])],
    ['crates/cli/src/main.rs', new Set(['crates/cli', 'packages/desktop'])],
    ['Cargo.lock', new Set(['crates/cli', 'packages/desktop'])],
    ['crates/core/src/lib.rs', new Set([...lib.RUST_PATHS, 'packages/desktop'])],
    ['README.md', new Set(lib.RUST_PATHS)],
    ['mise.toml', new Set(lib.COMPONENT_PATHS)],
  ]) {
    const before = git('rev-parse', 'HEAD');
    commit(path);
    assert.deepEqual(select(before), expected, `unexpected selection for ${path}`);
  }
});

test('unified mise-tasks/sign-macos validates MACOS_* credentials and --allow-unsigned', t => {
  const dir = mkdtempSync(join(tmpdir(), 'quorgi-sign-task-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const signTask = join(lib.ROOT, 'mise-tasks/sign-macos');
  const inputDmg = join(dir, 'quorgi-0.2.2.dmg');
  writeFileSync(inputDmg, 'fake-dmg-bytes');

  const runSign = (args, extraEnv = {}) => {
    const cleanEnv = Object.fromEntries(
      Object.entries(process.env).filter(
        ([k]) => !k.startsWith('MACOS_') && !k.startsWith('QUORGI_MACOS_') && !k.startsWith('usage_')
      )
    );
    return spawnSync('/bin/bash', [signTask, ...args], {
      cwd: dir,
      env: { ...cleanEnv, ...extraEnv },
      encoding: 'utf8',
    });
  };

  assert.notEqual(runSign([inputDmg]).status, 0);
  const unsignedOut = join(dir, 'unsigned-copy.dmg');
  assert.equal(runSign(['--allow-unsigned', inputDmg, unsignedOut]).status, 0);
  assert.equal(readFileSync(unsignedOut, 'utf8'), 'fake-dmg-bytes');
  assert.notEqual(runSign(['--allow-unsigned', inputDmg, unsignedOut]).status, 0);
  assert.notEqual(
    runSign(['--allow-unsigned', inputDmg, join(dir, 'out2.dmg')], { MACOS_NOTARY_KEY_ID: 'ABC1234567' }).status,
    0
  );
});
