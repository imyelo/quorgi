#!/usr/bin/env node
//MISE description="CI helper for staging preview selection, stamping, and publishing"
//MISE hide=true
import { spawnSync } from 'node:child_process';
import { copyFileSync, lstatSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import {
  COMPONENTS,
  COMPONENT_PATHS,
  CONFIG,
  RUST_PATHS,
  SHA_RE,
  compareCoreVersion,
  crateName,
  exec,
  git,
  isAncestor,
  parseCargoPackage,
  parseSemver,
  writeOutputs,
} from './lib.mjs';

const RELEASE_INPUTS = ['README.md', 'LICENSE', 'Cargo.lock', '.release-please-manifest.json'];

function defaultDeps() {
  return {
    exec: (cmd, args, options) => exec(cmd, args, options),
    git: (cwd, ...args) => git(cwd, ...args),
    spawn: (cmd, args, options) => spawnSync(cmd, args, options),
    ghApi: (path, { missingOk = false } = {}) => {
      const repo = process.env.GITHUB_REPOSITORY;
      const res = spawnSync('gh', ['api', `repos/${repo}/${path}`], { encoding: 'utf8' });
      if (res.status !== 0) {
        if (missingOk && (res.stderr || '').includes('HTTP 404')) return null;
        throw new Error(`Could not read GitHub ${path}.`);
      }
      return JSON.parse(res.stdout);
    },
    ghRun: (...args) => {
      const res = spawnSync('gh', args, { stdio: 'inherit' });
      if (res.status !== 0) throw new Error(`gh ${args[0]} failed with status ${res.status}.`);
    },
  };
}

function updateCargoToml(tomlText, packageVersion, rustVersionsByName) {
  let section = '';
  return tomlText
    .split('\n')
    .map(line => {
      const trimmed = line.trim();
      if (trimmed.startsWith('[')) {
        section = trimmed;
        return line;
      }
      if (section === '[package]' && /^\s*version\s*=\s*"[^"]*"/.test(line)) {
        return line.replace(/^(\s*version\s*=\s*)"[^"]*"/, `$1"${packageVersion}"`);
      }
      if (section === '[dependencies]' || section === '[dev-dependencies]' || section === '[build-dependencies]') {
        const dep = /^\s*([A-Za-z0-9_-]+)\s*=\s*\{.*path\s*=\s*"[^"]*".*\}/.exec(line);
        if (dep && rustVersionsByName.has(dep[1])) {
          return line.replace(/(version\s*=\s*)"[^"]*"/, `$1"${rustVersionsByName.get(dep[1])}"`);
        }
      }
      return line;
    })
    .join('\n');
}

function updateCargoLock(lockText, rustVersionsByName) {
  const parts = lockText.split('[[package]]\n');
  for (let i = 1; i < parts.length; i++) {
    if (/^source\s*=/m.test(parts[i])) continue;
    const nameMatch = /^name\s*=\s*"([^"]+)"/m.exec(parts[i]);
    if (nameMatch && rustVersionsByName.has(nameMatch[1])) {
      parts[i] = parts[i].replace(/^(version\s*=\s*)"[^"]+"/m, `$1"${rustVersionsByName.get(nameMatch[1])}"`);
    }
  }
  return parts.join('[[package]]\n');
}

function stableSourceVersion(value) {
  const v = parseSemver(value);
  if (!v.preRelease) return v;
  if (!/^[0-9A-Za-z-]+\.[1-9][0-9]*$/.test(v.preRelease) || v.patch === 0) {
    throw new Error('Unexpected prerelease version in source manifest.');
  }
  return { major: v.major, minor: v.minor, patch: v.patch - 1, preRelease: null, build: null };
}

export function preparePreview({ root, ref, runNumber, sha, paths = COMPONENT_PATHS, write = true }) {
  if (!/^staging\/[0-9A-Za-z-]+$/.test(ref) || /^staging\/0[0-9]+$/.test(ref)) {
    throw new Error('Use staging/<channel> with a valid SemVer prerelease identifier.');
  }
  if (!/^[1-9][0-9]*$/.test(runNumber) || !SHA_RE.test(sha)) {
    throw new Error('A positive workflow run number and 40-char SHA are required.');
  }
  if (!Array.isArray(paths) || paths.some(p => !COMPONENT_PATHS.includes(p)) || new Set(paths).size !== paths.length) {
    throw new Error('Preview paths must be a unique array of known component paths.');
  }
  const selected = COMPONENT_PATHS.filter(p => paths.includes(p));
  if (selected.length === 0) return [];

  const channel = ref.slice('staging/'.length);
  const sourceRoot = realpathSync(root);
  const read = rel => {
    const file = resolve(sourceRoot, rel);
    if (!lstatSync(file).isFile() || !realpathSync(file).startsWith(`${sourceRoot}/`)) {
      throw new Error('Preview manifests must be regular files inside the source checkout.');
    }
    return readFileSync(file, 'utf8');
  };

  const baseline = JSON.parse(read('.release-please-manifest.json'));
  const hasRust = selected.some(p => RUST_PATHS.has(p));
  const prepPaths = COMPONENT_PATHS.filter(p => selected.includes(p) || (hasRust && RUST_PATHS.has(p)));
  const versions = new Map();
  const rustVersions = new Map();
  const manifests = new Map();

  for (const path of prepPaths) {
    const rust = RUST_PATHS.has(path);
    const filename = rust ? 'Cargo.toml' : path === 'packages/esm' ? 'package.json' : 'mygo.json';
    const content = read(`${path}/${filename}`);
    const manifest = rust ? parseCargoPackage(content) : JSON.parse(content);
    manifests.set(path, { filename, content, manifest, rust });
    if (!selected.includes(path)) continue;

    const recorded = parseSemver(baseline[path]);
    const source = stableSourceVersion(manifest.version);
    const base = compareCoreVersion(source, recorded) > 0 ? source : recorded;
    const version = `${base.major}.${base.minor}.${base.patch + 1}-${channel}.${runNumber}`;
    versions.set(path, version);
    if (rust) rustVersions.set(manifest.name, version);
  }

  if (write) {
    for (const [path, { filename, content, manifest, rust }] of manifests) {
      const updated = rust
        ? updateCargoToml(content, versions.get(path) || manifest.version, rustVersions)
        : `${JSON.stringify({ ...manifest, version: versions.get(path) }, null, 2)}\n`;
      writeFileSync(resolve(sourceRoot, path, filename), updated);
    }
    if (hasRust) writeFileSync(resolve(sourceRoot, 'Cargo.lock'), updateCargoLock(read('Cargo.lock'), rustVersions));
    if (selected.includes('packages/esm')) {
      const lock = JSON.parse(read('packages/esm/package-lock.json'));
      lock.version = versions.get('packages/esm');
      if (lock.packages?.['']) lock.packages[''].version = lock.version;
      writeFileSync(resolve(sourceRoot, 'packages/esm/package-lock.json'), `${JSON.stringify(lock, null, 2)}\n`);
    }
  }

  return selected.map(path => {
    const component = COMPONENTS[path];
    const version = versions.get(path);
    return { path, component, tag_name: `${component}-v${version}`, sha, version };
  });
}

function commitId(repo, ref) {
  const res = spawnSync('git', ['-C', repo, 'rev-parse', '--verify', '--quiet', '--end-of-options', `${ref}^{commit}`], {
    encoding: 'utf8',
  });
  return res.status === 0 ? res.stdout.trim() : null;
}

function comparisonBase(repo, before, mainRef) {
  if (before && before !== '0'.repeat(40)) {
    const base = commitId(repo, before);
    return base && isAncestor(repo, base, 'HEAD') ? base : null;
  }
  for (const ref of ['refs/remotes/origin/release', 'refs/tags/v0.2.2', mainRef].filter(Boolean)) {
    const res = spawnSync('git', ['-C', repo, 'merge-base', ref, 'HEAD'], { encoding: 'utf8' });
    if (res.status === 0) return res.stdout.trim();
  }
  return null;
}

function parseMonorepoRoot(tomlText) {
  for (const rawLine of tomlText.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith('#')) continue;
    if (line.startsWith('[')) break;
    const eq = line.indexOf('=');
    if (eq === -1) throw new SyntaxError(`Malformed mise.toml line: ${line}`);
    if (line.slice(0, eq).trim() === 'monorepo_root') {
      const val = line.slice(eq + 1).replace(/#.*$/, '').trim();
      if (val === 'true') return true;
      if (val === 'false') return false;
      throw new SyntaxError(`Invalid monorepo_root in mise.toml: ${val}`);
    }
  }
  return undefined;
}

function projectGraph(repo, deps) {
  const projects = JSON.parse(deps.exec('mise', ['-C', repo, 'tasks', 'graph', '--json'])).projects || [];
  const roots = new Map(projects.map(p => [p.id, p.root]));
  const rootSet = new Set(roots.values());
  if (projects.length !== COMPONENT_PATHS.length || COMPONENT_PATHS.some(p => !rootSet.has(p))) {
    throw new Error('The mise project graph must match the canonical release component paths.');
  }
  const depsByRoot = new Map(projects.map(p => [p.root, p.dependencies.map(d => roots.get(d))]));
  const ancestry = new Map();
  const visit = node => {
    if (ancestry.has(node)) return ancestry.get(node);
    const set = new Set([node]);
    for (const dep of depsByRoot.get(node) || []) for (const item of visit(dep)) set.add(item);
    ancestry.set(node, set);
    return set;
  };
  for (const root of depsByRoot.keys()) visit(root);
  return { roots, ancestry };
}

export function selectPreview(repo, before, mainRef = 'refs/remotes/origin/main', deps = defaultDeps()) {
  const repoPath = String(repo);
  if (!deps.git(repoPath, 'ls-tree', '--name-only', 'HEAD', '--', 'mise.toml')) return [...COMPONENT_PATHS];
  const flag = parseMonorepoRoot(deps.git(repoPath, 'show', 'HEAD:mise.toml'));
  if (flag === undefined) return [...COMPONENT_PATHS];
  if (flag !== true) throw new Error('Preview selection requires monorepo_root = true.');

  const base = comparisonBase(repoPath, before, mainRef);
  if (base === null) return [...COMPONENT_PATHS];

  const { roots, ancestry } = projectGraph(repoPath, deps);
  const diff = deps.git(repoPath, 'diff', '--no-renames', '--name-only', base, 'HEAD', '--', ...RELEASE_INPUTS);
  const files = new Set(diff ? diff.split(/\r?\n/) : []);
  const seeds = files.has('Cargo.lock') ? new Set(['crates/cli']) : new Set();

  if (files.has('.release-please-manifest.json')) {
    const readManifest = ref =>
      deps.git(repoPath, 'ls-tree', '--name-only', ref, '--', '.release-please-manifest.json')
        ? JSON.parse(deps.git(repoPath, 'show', `${ref}:.release-please-manifest.json`))
        : {};
    const oldV = readManifest(base);
    const newV = readManifest('HEAD');
    for (const p of COMPONENT_PATHS) if (oldV[p] !== newV[p]) seeds.add(p);
  }

  const affected = JSON.parse(
    deps.exec('mise', [
      '-C', repoPath, 'run', '--affected', '--affected-json', '--affected-committed',
      '--affected-base', base, '--affected-head', 'HEAD', 'check',
    ])
  );
  const selected = new Set((affected.projects || []).map(p => p.root));
  for (const p of COMPONENT_PATHS) {
    if ([...ancestry.get(p)].some(dep => seeds.has(dep))) selected.add(p);
  }

  if (files.has('README.md') || files.has('LICENSE')) {
    for (const p of RUST_PATHS) selected.add(p);
  } else {
    const selectedRust = [...RUST_PATHS].filter(p => selected.has(p));
    if (selectedRust.length > 0 && selectedRust.length < RUST_PATHS.size) {
      const needed = new Set();
      for (const p of selectedRust) for (const d of ancestry.get(p)) if (RUST_PATHS.has(d)) needed.add(d);
      const versions = JSON.parse(deps.git(repoPath, 'show', 'HEAD:.release-please-manifest.json'));
      const changed = new Set();
      for (const p of needed) {
        if (selected.has(p)) continue;
        const released =
          commitId(repoPath, `refs/tags/${COMPONENTS[p]}-v${versions[p]}`) ??
          (versions[p] === '0.2.1' ? commitId(repoPath, 'c7db82c872431f878f1496a15c4791bc38ac7757') ?? commitId(repoPath, CONFIG['bootstrap-sha']) : null);
        if (!released || deps.git(repoPath, 'diff', '--name-only', '--no-renames', released, 'HEAD', '--', 'Cargo.toml', p, `:(exclude)${p}/tests/**`)) {
          changed.add(p);
        }
      }
      for (const p of needed) if ([...ancestry.get(p)].some(d => changed.has(d))) selected.add(p);
    }
  }
  return COMPONENT_PATHS.filter(p => selected.has(p));
}

export function planPreview({ root, ref, beforeSha, mainRef, runNumber, sha, deleted }, deps = defaultDeps()) {
  if (deleted === 'true') return { paths: [], components: [], rust: false, npm: false, desktop: false };
  const paths = selectPreview(root, beforeSha, mainRef, deps);
  const components = preparePreview({ root, ref, runNumber, sha, paths, write: false });
  return {
    paths,
    components,
    rust: paths.some(p => RUST_PATHS.has(p)),
    npm: paths.includes('packages/esm'),
    desktop: paths.includes('packages/desktop'),
  };
}

export function packageRust(sourceDir, components, destRoot, deps = defaultDeps()) {
  const pkgs = components
    .filter(r => RUST_PATHS.has(r.path))
    .map(record => ({ name: crateName(record.path, sourceDir), record }));
  if (pkgs.length === 0) return;

  const args = ['package', '--no-verify', '--locked', '--allow-dirty', ...pkgs.flatMap(p => ['--package', p.name])];
  const res = deps.spawn('cargo', args, { cwd: sourceDir, stdio: 'inherit' });
  if (res.status !== 0) throw new Error(`cargo package failed with status ${res.status}.`);

  for (const { name, record } of pkgs) {
    const file = `${name}-${record.version}.crate`;
    const dest = resolve(destRoot, record.component);
    mkdirSync(dest, { recursive: true });
    copyFileSync(resolve(sourceDir, 'target/package', file), resolve(dest, file));
  }
}

export function assetsFor(record, rootDir) {
  const root = realpathSync(rootDir);
  const { path, version } = record;
  const component = COMPONENTS[path];
  let assets;
  if (RUST_PATHS.has(path)) {
    assets = [resolve(root, 'packages', component, `${crateName(path)}-${version}.crate`)];
  } else if (path === 'packages/esm') {
    assets = [resolve(root, 'packages', component, `quorgi-${version}.tgz`)];
  } else {
    const [stablePart, pre] = version.split('-');
    assets = [
      resolve(root, 'desktop-macos', `quorgi-${version}.dmg`),
      resolve(root, 'desktop-linux', `quorgi-${version}-linux-amd64.tar.gz`),
      resolve(root, 'desktop-linux', `quorgi_${stablePart}~${pre.replaceAll('-', '.')}_amd64.deb`),
      resolve(root, 'desktop-linux', `quorgi-${stablePart}~${pre.replaceAll('-', '_')}-1.x86_64.rpm`),
      resolve(root, 'desktop-linux', 'install.sh'),
      resolve(root, 'desktop-linux', 'PKGBUILD'),
    ];
  }
  for (const asset of assets) {
    let stat;
    try {
      stat = lstatSync(asset);
    } catch {
      throw new Error(`Missing expected preview asset for ${component}: ${asset}`);
    }
    if (!stat.isFile() || stat.isSymbolicLink() || !realpathSync(asset).startsWith(`${root}/`)) {
      throw new Error(`Expected regular preview file inside ${root} for ${component}.`);
    }
  }
  return assets;
}

export function publishPreview(directory, { components, sha, ref, runId }, deps = defaultDeps()) {
  if (!/^staging\/[0-9A-Za-z-]+$/.test(ref) || !SHA_RE.test(sha)) throw new Error('Invalid staging ref or SHA.');
  const deliveries = components.map(record => [record, assetsFor(record, directory)]);
  for (const [record, assets] of deliveries) {
    const tag = record.tag_name;
    let release = deps.ghApi(`releases/tags/${encodeURIComponent(tag)}`, { missingOk: true });
    if (release === null) {
      const notes = `Preview of \`${record.path}\` from \`${ref}\` at \`${sha}\`.\n\nBuild run: https://github.com/${process.env.GITHUB_REPOSITORY}/actions/runs/${runId}\n`;
      deps.ghRun('release', 'create', tag, '--target', sha, '--prerelease', '--latest=false', '--title', tag, '--notes', notes);
      release = deps.ghApi(`releases/tags/${encodeURIComponent(tag)}`);
    }
    const existing = new Set((release.assets || []).map(a => a.name));
    for (const asset of assets) {
      if (!existing.has(asset.split('/').pop())) deps.ghRun('release', 'upload', tag, asset);
    }
  }
}

async function main(argv = process.argv.slice(2)) {
  const [cmd, ...rest] = argv;
  switch (cmd) {
    case 'select':
      console.log(JSON.stringify(selectPreview(resolve(rest[0]), rest[1] || '', rest[2])));
      return;
    case 'plan':
      writeOutputs(
        planPreview({
          root: resolve(rest[0]),
          ref: process.env.PREVIEW_REF || '',
          beforeSha: process.env.BEFORE_SHA || '',
          mainRef: process.env.MAIN_REF || 'refs/remotes/origin/main',
          runNumber: process.env.GITHUB_RUN_NUMBER || '',
          sha: process.env.GITHUB_SHA || '',
          deleted: process.env.DELETED || 'false',
        })
      );
      return;
    case 'stamp': {
      const { values } = parseArgs({
        args: rest,
        options: {
          root: { type: 'string' },
          ref: { type: 'string' },
          'run-number': { type: 'string' },
          sha: { type: 'string' },
          paths: { type: 'string' },
        },
      });
      const components = preparePreview({
        root: resolve(values.root),
        ref: values.ref || '',
        runNumber: values['run-number'] || '',
        sha: values.sha || '',
        paths: values.paths === undefined ? undefined : JSON.parse(values.paths),
      });
      writeOutputs({ components });
      console.log(JSON.stringify(components));
      return;
    }
    case 'package-rust':
      packageRust(
        resolve(rest[0]),
        JSON.parse(process.env.PREVIEW_COMPONENTS || '[]'),
        resolve(process.env.RUNNER_TEMP || '', 'preview-packages')
      );
      return;
    case 'publish':
      publishPreview(resolve(rest[0]), {
        components: JSON.parse(process.env.PREVIEW_COMPONENTS || '[]'),
        sha: process.env.PREVIEW_SHA || '',
        ref: process.env.PREVIEW_REF || '',
        runId: process.env.PREVIEW_RUN_ID || '',
      });
      return;
    default:
      throw new Error(`Unknown staging command: ${cmd || '(none)'}`);
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch(error => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
