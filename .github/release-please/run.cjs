const { appendFileSync } = require('node:fs');
const { GitHub, Manifest } = require('release-please');
const { registerPlugins } = require('./plugins.cjs');
const { stableHistory, requireStableManifest } = require('./stable-history.cjs');

async function main() {
  const [owner, repo] = (process.env.GITHUB_REPOSITORY || '').split('/');
  if (!owner || !repo || !process.env.GH_TOKEN || !process.env.GITHUB_OUTPUT) {
    throw new Error('GITHUB_REPOSITORY, GH_TOKEN and GITHUB_OUTPUT are required.');
  }
  registerPlugins();
  const github = stableHistory(await GitHub.create({ owner, repo, token: process.env.GH_TOKEN }));
  const manifest = await Manifest.fromManifest(github, 'main');
  requireStableManifest(manifest);
  const created = await manifest.createReleases();
  const releases = created.filter(Boolean).map(release => ({
    path: release.path,
    tag_name: release.tagName,
    sha: release.sha,
    version: release.version,
  }));
  appendFileSync(process.env.GITHUB_OUTPUT, `components=${JSON.stringify(releases)}\n`);
  try {
    await manifest.createPullRequests();
  } catch (error) {
    if (releases.length === 0) throw error;
    console.warn('::warning::Release PR maintenance failed. Created releases will continue to delivery. Rerun release planning to refresh the PR.');
  }
}

main().catch(error => {
  console.error(error.message);
  process.exitCode = 1;
});
