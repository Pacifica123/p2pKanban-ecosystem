import { build } from 'esbuild';
import fs from 'node:fs';
const result = await build({
  entryPoints: ['src/app.js', 'src/engine.ts'],
  outdir: 'public',
  bundle: true,
  format: 'iife',
  platform: 'browser',
  minify: true,
  target: 'es2022',
  metafile: true,
  legalComments: 'inline',
});
const licenses = new Set();
for (const f of Object.keys(result.metafile.inputs)) {
  if (!f.startsWith('node_modules/')) continue;
  const match = f.match(/^.*node_modules\/(?:@[^/]+\/)?[^/]+/)[0];
  const file = fs.readdirSync(match).find((s) => /^license/i.test(s));
  if (!file) throw Error(match);
  licenses.add(match + '\n' + fs.readFileSync(match + '/' + file, 'utf8'));
}
fs.writeFileSync('public/NOTICE.txt', [...licenses].join('\n\n'));
