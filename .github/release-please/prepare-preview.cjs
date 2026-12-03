const { appendFileSync } = require('node:fs');
const { parseArgs } = require('node:util');
const { preparePreview } = require('./preview.cjs');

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
