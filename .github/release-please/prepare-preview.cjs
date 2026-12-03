const { appendFileSync, lstatSync, readFileSync, realpathSync, writeFileSync } = require('node:fs');
const { resolve } = require('node:path');
const { parseArgs } = require('node:util');
const { Version } = require('release-please/build/src/version');
const { CargoToml } = require('release-please/build/src/updaters/rust/cargo-toml');
const { CargoLock } = require('release-please/build/src/updaters/rust/cargo-lock');
const { parseCargoManifest } = require('release-please/build/src/updaters/rust/common');
const { PackageLockJson } = require('release-please/build/src/updaters/node/package-lock-json');

const componentPaths = [
  'crates/core', 'crates/providers', 'crates/api', 'crates/mcp', 'crates/cli',
  'packages/esm', 'packages/desktop',
];
const logger = { info() {}, warn() {}, error() {}, debug() {} };

function stableSourceVersion(value) {
  const version = Version.parse(value);
  if (!version.preRelease) return version;
  // A second preparation of the same disposable tree keeps its release base.
  if (!/^[0-9A-Za-z-]+\.[1-9][0-9]*$/.test(version.preRelease) || version.patch === 0) {
    throw new Error('Source prereleases must have been prepared by this preview helper.');
  }
  return new Version(version.major, version.minor, version.patch - 1);
}

function preparePreview({ root, ref, runNumber, sha, paths = componentPaths }) {
  if (!/^staging\/[0-9A-Za-z-]+$/.test(ref) || /^staging\/0[0-9]+$/.test(ref)) {
    throw new Error('Use staging/<channel> with one SemVer prerelease identifier as the channel.');
  }
  if (!/^[1-9][0-9]*$/.test(runNumber) || !/^[0-9a-f]{40}$/.test(sha)) {
    throw new Error('A positive workflow run number and full source commit SHA are required.');
  }
  if (!Array.isArray(paths) || paths.some(path => !componentPaths.includes(path)) || new Set(paths).size !== paths.length) {
    throw new Error('Preview paths must be a unique array of supported component paths.');
  }
  const selected = componentPaths.filter(path => paths.includes(path));
  if (selected.length === 0) return [];
  const channel = ref.slice('staging/'.length);
  const sourceRoot = realpathSync(root);
  const read = path => {
    const file = resolve(sourceRoot, path);
    if (!lstatSync(file).isFile() || !realpathSync(file).startsWith(`${sourceRoot}/`)) {
      throw new Error('Preview manifests must be regular files inside the source checkout.');
    }
    return readFileSync(file, 'utf8');
  };
  // Component identities come from the trusted helper checkout. A staging
  // source tree supplies version data, never publishing destinations.
  const config = JSON.parse(readFileSync(resolve(__dirname, '../../release-please-config.json'), 'utf8'));
  const baseline = JSON.parse(read('.release-please-manifest.json'));
  const updates = new Map();
  const versions = new Map();
  const rustVersions = new Map();
  const manifests = new Map();

  const hasRust = selected.some(path => path.startsWith('crates/'));
  const preparationPaths = componentPaths.filter(path => selected.includes(path) || (hasRust && path.startsWith('crates/')));
  for (const path of preparationPaths) {
    let manifest;
    if (path.startsWith('crates/')) {
      const content = read(`${path}/Cargo.toml`);
      manifest = parseCargoManifest(content).package;
      manifests.set(path, content);
    } else {
      const filename = path === 'packages/esm' ? 'package.json' : 'mygo.json';
      manifest = JSON.parse(read(`${path}/${filename}`));
    }
    if (!selected.includes(path)) continue;
    const recorded = Version.parse(baseline[path]);
    if (recorded.preRelease) throw new Error('The stable release manifest must contain stable versions.');
    const source = stableSourceVersion(manifest.version);
    const base = source.compare(recorded) > 0 ? source : recorded;
    const version = new Version(base.major, base.minor, base.patch + 1, `${channel}.${runNumber}`);
    versions.set(path, version);
    if (path.startsWith('crates/')) rustVersions.set(manifest.name, version);
  }

  for (const [path, content] of manifests) {
    updates.set(`${path}/Cargo.toml`, new CargoToml({
      version: versions.get(path) || Version.parse(parseCargoManifest(content).package.version),
      versionsMap: rustVersions,
    }).updateContent(content, logger));
  }
  if (hasRust) updates.set('Cargo.lock', new CargoLock(rustVersions).updateContent(read('Cargo.lock'), logger));
  for (const [path, filename] of [['packages/esm', 'package.json'], ['packages/desktop', 'mygo.json']]) {
    if (!selected.includes(path)) continue;
    const manifest = JSON.parse(read(`${path}/${filename}`));
    manifest.version = versions.get(path).toString();
    updates.set(`${path}/${filename}`, `${JSON.stringify(manifest, null, 2)}\n`);
  }
  if (selected.includes('packages/esm')) {
    updates.set('packages/esm/package-lock.json', new PackageLockJson({
      version: versions.get('packages/esm'),
    }).updateContent(read('packages/esm/package-lock.json'), logger));
  }

  const components = selected.map(path => {
    const component = config.packages[path].component;
    if (!/^[a-z0-9][a-z0-9-]*$/.test(component)) throw new Error('Invalid component name.');
    const version = versions.get(path).toString();
    return { path, component, tag_name: `${component}-v${version}`, sha, version };
  });
  for (const [path, content] of updates) writeFileSync(resolve(sourceRoot, path), content);
  return components;
}

function main() {
  const { values } = parseArgs({ options: {
    root: { type: 'string' }, ref: { type: 'string' },
    'run-number': { type: 'string' }, sha: { type: 'string' }, paths: { type: 'string' },
  } });
  if (!values.root) throw new Error('--root is required.');
  const components = preparePreview({
    root: values.root, ref: values.ref || '', runNumber: values['run-number'] || '', sha: values.sha || '',
    paths: values.paths === undefined ? undefined : JSON.parse(values.paths),
  });
  const json = JSON.stringify(components);
  if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, `components=${json}\n`);
  console.log(json);
}

if (require.main === module) {
  try { main(); } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}

module.exports = { preparePreview };
