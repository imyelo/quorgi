const { TagName } = require('release-please/build/src/util/tag-name');

function stableHistory(github) {
  for (const [method, name] of [['releaseIterator', 'tagName'], ['tagIterator', 'name']]) {
    const original = github[method].bind(github);
    github[method] = async function* (options = {}) {
      const { maxResults, ...unlimited } = options;
      if (maxResults !== undefined && maxResults <= 0) return;
      let yielded = 0;
      for await (const item of original(unlimited)) {
        const tag = TagName.parse(item[name]);
        if (item.draft || item.prerelease || tag?.version.preRelease) continue;
        yield item;
        yielded++;
        if (maxResults !== undefined && yielded >= maxResults) return;
      }
    };
  }
  const createRelease = github.createRelease?.bind(github);
  if (createRelease) {
    github.createRelease = async (release, options) => {
      if (release.tag.version.preRelease || options?.prerelease) {
        throw new Error('Stable release automation cannot publish a prerelease.');
      }
      return createRelease(release, options);
    };
  }
  return github;
}

function requireStableManifest(manifest) {
  if (Object.values(manifest.releasedVersions).some(version => version.preRelease)) {
    throw new Error('Stable release automation requires stable manifest versions.');
  }
}

module.exports = { stableHistory, requireStableManifest };
