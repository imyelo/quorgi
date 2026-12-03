import { execFileSync, spawnSync } from 'node:child_process';
import { appendFileSync, readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const CI_DIR = dirname(fileURLToPath(import.meta.url));
export const ROOT = resolve(CI_DIR, '../..');
export const CONFIG = JSON.parse(readFileSync(resolve(ROOT, 'release-please-config.json'), 'utf8'));
export const COMPONENT_PATHS = Object.keys(CONFIG.packages);
export const COMPONENTS = Object.fromEntries(
  COMPONENT_PATHS.map(path => [path, CONFIG.packages[path].component])
);
export const RUST_PATHS = new Set(
  COMPONENT_PATHS.filter(path => CONFIG.packages[path]['release-type'] === 'rust')
);

export const SEMVER_RE = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z.-]+))?(?:\+([0-9A-Za-z.-]+))?$/;
export const SHA_RE = /^[0-9a-f]{40}$/;

export function parseSemver(value) {
  const match = typeof value === 'string' ? SEMVER_RE.exec(value) : null;
  if (!match) throw new Error(`Invalid semantic version: ${JSON.stringify(value)}.`);
  return {
    major: Number(match[1]),
    minor: Number(match[2]),
    patch: Number(match[3]),
    preRelease: match[4] ?? null,
    build: match[5] ?? null,
  };
}

export function compareCoreVersion(left, right) {
  return left.major - right.major || left.minor - right.minor || left.patch - right.patch;
}

export function parseCargoPackage(tomlText) {
  let inPackage = false;
  let name = null;
  let version = null;
  for (const rawLine of tomlText.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith('#')) continue;
    if (line.startsWith('[')) {
      inPackage = line === '[package]';
      continue;
    }
    if (!inPackage) continue;
    const match = /^([A-Za-z0-9_-]+)\s*=\s*"([^"]*)"\s*(?:#.*)?$/.exec(line);
    if (!match) continue;
    if (match[1] === 'name') name = match[2];
    if (match[1] === 'version') version = match[2];
  }
  if (!name || !version) throw new Error('Cargo.toml is missing [package] name or version.');
  return { name, version };
}

export function crateName(path, root = ROOT) {
  return parseCargoPackage(readFileSync(resolve(root, path, 'Cargo.toml'), 'utf8')).name;
}

export function writeOutputs(values, outputPath = process.env.GITHUB_OUTPUT) {
  if (!outputPath) return;
  let lines = '';
  for (const [name, value] of Object.entries(values)) {
    if (value === undefined) continue;
    const serialized = typeof value === 'string' ? value : JSON.stringify(value);
    lines += `${name}=${serialized}\n`;
  }
  appendFileSync(outputPath, lines);
}

export function exec(command, args, options = {}) {
  return execFileSync(command, args, {
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
    ...options,
  }).trim();
}

export function git(cwd, ...args) {
  return exec('git', args, { cwd });
}

export function isAncestor(cwd, older, newer) {
  const result = spawnSync('git', ['merge-base', '--is-ancestor', older, newer], { cwd });
  if (result.status !== 0 && result.status !== 1) {
    throw new Error(`git merge-base failed with status ${result.status}.`);
  }
  return result.status === 0;
}
