#!/usr/bin/env node
//MISE description="CI helper for formal component releases"
//MISE hide=true
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  COMPONENTS,
  COMPONENT_PATHS,
  RUST_PATHS,
  SEMVER_RE,
  SHA_RE,
  crateName,
  exec,
  git,
  isAncestor,
  writeOutputs,
} from './lib.mjs';

function defaultDeps() {
  return {
    git: (cwd, ...args) => git(cwd, ...args),
    gh: (...args) => exec('gh', args),
    spawn: (cmd, args, options) => spawnSync(cmd, args, { stdio: 'inherit', ...options }),
    fetchStatus: async url => {
      const response = await fetch(url, { headers: { 'User-Agent': 'quorgi-release-ci' } });
      if (response.status === 404) return null;
      if (!response.ok) throw new Error(`HTTP ${response.status} for ${url}`);
      return response.json();
    },
  };
}

export function validateStableRecord(record) {
  const path = record?.path;
  if (!path || !(path in COMPONENTS)) throw new Error(`Unsupported component: ${JSON.stringify(path)}.`);
  const version = record?.version ?? '';
  if (typeof version !== 'string' || !SEMVER_RE.test(version) || version.split('+', 1)[0].includes('-')) {
    throw new Error(`Stable release requires a non-prerelease version, got ${JSON.stringify(version)}.`);
  }
  if (record?.tag_name !== `${COMPONENTS[path]}-v${version}`) {
    throw new Error(`Tag ${record?.tag_name} does not match ${path} ${version}.`);
  }
  if (!SHA_RE.test(record?.sha ?? '')) throw new Error('Release SHA must be a 40-char commit hash.');
  return { path, tag_name: record.tag_name, sha: record.sha, version };
}

export function collectActionReleases(actionOutputs) {
  if (String(actionOutputs?.releases_created) !== 'true') return [];
  const paths = JSON.parse(actionOutputs.paths_released || '[]');
  return paths.map(path =>
    validateStableRecord({
      path,
      tag_name: actionOutputs[`${path}--tag_name`],
      sha: actionOutputs[`${path}--sha`],
      version: actionOutputs[`${path}--version`],
    })
  );
}

export function recoverBatch(sourceDir, { component, tag }, deps = defaultDeps()) {
  if (!(component in COMPONENTS)) throw new Error(`Unsupported component: ${component}.`);
  const prefix = `${COMPONENTS[component]}-v`;
  if (!tag?.startsWith(prefix)) throw new Error(`Tag ${tag} does not belong to ${component}.`);
  const sha = deps.git(sourceDir, 'rev-parse', `refs/tags/${tag}^{commit}`);
  if (!isAncestor(sourceDir, sha, 'refs/remotes/origin/main')) {
    throw new Error('Recovered tag commit must be on main.');
  }
  const parents = deps.git(sourceDir, 'rev-list', '--parents', '-n', '1', sha).split(/\s+/);
  if (parents.length < 2) throw new Error('Release commit must have a parent.');
  const manifestPath = '.release-please-manifest.json';
  const before = JSON.parse(deps.git(sourceDir, 'show', `${parents[1]}:${manifestPath}`));
  const after = JSON.parse(deps.git(sourceDir, 'show', `${sha}:${manifestPath}`));

  const batch = [];
  for (const [path, version] of Object.entries(after)) {
    if (before[path] === version) continue;
    const record = validateStableRecord({ path, tag_name: `${COMPONENTS[path]}-v${version}`, sha, version });
    const release = JSON.parse(deps.gh('release', 'view', record.tag_name, '--json', 'isDraft,isPrerelease'));
    if (release.isDraft || release.isPrerelease) {
      throw new Error(`Expected published stable GitHub Release for ${record.tag_name}.`);
    }
    batch.push(record);
  }
  if (!batch.some(item => item.tag_name === tag)) {
    throw new Error(`Tag ${tag} is missing from the manifest diff at ${sha}.`);
  }
  return batch;
}

export function desktopSigningIdentity(tomlText) {
  for (const rawLine of tomlText.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line.startsWith('QUORGI_MACOS_SIGNING_IDENTITY')) continue;
    const eq = line.indexOf('=');
    let value = null;
    try {
      value = JSON.parse(line.slice(eq + 1).trim());
    } catch {
      value = null;
    }
    if (typeof value === 'string' && value.trim() && ![...value].some(c => c.charCodeAt(0) < 32 || c.charCodeAt(0) === 127)) {
      return value;
    }
    break;
  }
  throw new Error('QUORGI_MACOS_SIGNING_IDENTITY must be a single-line literal string.');
}

export function planDelivery(rawRecords, sourceDir = null, deps = defaultDeps()) {
  const releases = rawRecords.map(validateStableRecord);
  const byPath = new Map(releases.map(r => [r.path, r]));
  if (byPath.size !== releases.length) throw new Error('Duplicate components in release batch.');
  const shas = [...new Set(releases.map(r => r.sha))];
  if (shas.length > 1) throw new Error('All components in one delivery batch must share a commit SHA.');

  const desktop = byPath.get('packages/desktop') ?? null;
  let signingIdentity = '';
  if (desktop && sourceDir) {
    signingIdentity = desktopSigningIdentity(deps.git(sourceDir, 'show', `${desktop.sha}:mise.release.toml`));
  }
  return {
    components: releases,
    sha: shas[0] ?? '',
    rust: COMPONENT_PATHS.filter(p => RUST_PATHS.has(p) && byPath.has(p)).map(p => byPath.get(p)),
    npm: byPath.get('packages/esm') ?? null,
    desktop,
    'desktop-version': desktop?.version ?? '',
    'signing-identity': signingIdentity,
  };
}

export async function publishRust(sourceDir, rawRecords, deps = defaultDeps()) {
  const byPath = new Map(rawRecords.map(r => [r.path, validateStableRecord(r)]));
  for (const path of COMPONENT_PATHS) {
    if (!byPath.has(path)) continue;
    const record = byPath.get(path);
    const name = crateName(path, sourceDir);
    const existing = await deps.fetchStatus(`https://crates.io/api/v1/crates/${name}/${record.version}`);
    if (existing !== null) {
      if (existing.version?.yanked) throw new Error(`${name} ${record.version} is yanked.`);
      console.log(`${name} ${record.version} is already published.`);
      continue;
    }
    const res = deps.spawn('cargo', ['publish', '--locked', '--no-verify', '--manifest-path', `${path}/Cargo.toml`], {
      cwd: sourceDir,
    });
    if (res.status !== 0) throw new Error(`cargo publish failed for ${name}.`);
  }
}

export async function publishNpm(directory, rawRecord, deps = defaultDeps()) {
  const record = validateStableRecord(rawRecord);
  const existing = await deps.fetchStatus(`https://registry.npmjs.org/quorgi/${record.version}`);
  if (existing !== null) {
    console.log(`quorgi ${record.version} is already published.`);
    return;
  }
  const tarball = resolve(directory, `quorgi-${record.version}.tgz`);
  const res = deps.spawn('npm', ['publish', tarball, '--provenance', '--ignore-scripts', '--access', 'public']);
  if (res.status !== 0) throw new Error('npm publish failed.');
}

export function advanceReleaseBranch(sourceDir, sha, deps = defaultDeps()) {
  if (!SHA_RE.test(sha)) throw new Error('Expected a 40-char commit SHA to advance release.');
  const check = spawnSync('git', ['rev-parse', '--verify', '--quiet', 'refs/remotes/origin/release^{commit}'], {
    cwd: sourceDir,
    encoding: 'utf8',
  });
  const current = check.status === 0 ? check.stdout.trim() : null;
  if (current && isAncestor(sourceDir, sha, current)) {
    console.log(`release already includes ${sha}.`);
    return;
  }
  if (current && !isAncestor(sourceDir, current, sha)) {
    throw new Error('Refusing to move a divergent release branch.');
  }
  const repo = process.env.GH_REPO || process.env.GITHUB_REPOSITORY;
  if (current === null) {
    deps.gh('api', `repos/${repo}/git/refs`, '-X', 'POST', '-f', 'ref=refs/heads/release', '-f', `sha=${sha}`);
  } else {
    deps.gh('api', `repos/${repo}/git/refs/heads/release`, '-X', 'PATCH', '-f', `sha=${sha}`, '-F', 'force=false');
  }
  console.log(`release advanced to ${sha}.`);
}

async function main(argv = process.argv.slice(2)) {
  const [cmd, dir] = argv;
  switch (cmd) {
    case 'collect':
      writeOutputs({ components: collectActionReleases(JSON.parse(process.env.ACTION_OUTPUTS || '{}')) });
      return;
    case 'recover':
      writeOutputs({
        components: recoverBatch(resolve(dir), {
          component: process.env.INPUT_COMPONENT || '',
          tag: process.env.INPUT_TAG || '',
        }),
      });
      return;
    case 'plan':
      writeOutputs(planDelivery(JSON.parse(process.env.RELEASE_COMPONENTS || '[]'), dir ? resolve(dir) : null));
      return;
    case 'publish-rust':
      await publishRust(resolve(dir), JSON.parse(process.env.RELEASE_COMPONENTS || '[]'));
      return;
    case 'publish-npm':
      await publishNpm(resolve(dir), JSON.parse(process.env.RELEASE_RECORD || '{}'));
      return;
    case 'advance':
      advanceReleaseBranch(resolve(dir), process.env.RELEASE_SHA || '');
      return;
    default:
      throw new Error(`Unknown stable command: ${cmd || '(none)'}`);
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch(error => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
