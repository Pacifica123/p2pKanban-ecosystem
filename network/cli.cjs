const fs = require('node:fs'),
  crypto = require('node:crypto');
if (!globalThis.crypto) globalThis.crypto = crypto.webcrypto;
if (!globalThis.MessageChannel) globalThis.MessageChannel = require('node:worker_threads').MessageChannel;
const args = process.argv.slice(2);
const variant = args.includes('--baseline') ? 'baseline' : 'assets';
const path = require('node:path').join(__dirname, variant, 'suite.js');
const report = {
  schema: 1,
  mode: 'isolated',
  node: process.version,
  variant,
  sha256: crypto.createHash('sha256').update(fs.readFileSync(path)).digest('hex'),
  rows: [],
};
require(path);
const timeout = setTimeout(() => {
  console.error('Timeout');
  process.exit(1);
}, 60000);
globalThis
  .networkSuite({ n: args.includes('--large') ? 1251 : 250 }, (x) => {
    if (x.status === 'running') return;
    report.rows.push(x);
  })
  .catch((e) => {
    console.error(e);
    process.exitCode = 1;
  })
  .finally(() => {
    clearTimeout(timeout);
    console.log(JSON.stringify(report, null, 2));
  });
