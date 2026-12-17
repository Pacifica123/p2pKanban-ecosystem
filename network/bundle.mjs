import { build } from 'esbuild';
import { resolve } from 'node:path';
import fs from 'node:fs';
const licenses = new Set();
for (const [entry, name] of [
  ['engine/src/engine.ts', 'engine'],
  ['lab/main.js', 'suite'],
  ['lab/shell-peer.js', 'peer'],
  ['lab/study.js', 'study'],
]) {
  const plugins =
    name !== 'suite'
      ? []
      : [
          {
            name: 'isolated-host',
            setup(b) {
              b.onResolve({ filter: /shared\/storage\/storage$/ }, () => ({
                path: resolve('lab/memory.ts'),
              }));
              b.onResolve({ filter: /shared\// }, (a) =>
                a.importer.includes('reference/android/')
                  ? { path: resolve('engine/src/shared/' + a.path.split('shared/')[1] + '.ts') }
                  : undefined,
              );
            },
          },
        ];
  const result = await build({
    entryPoints: [entry],
    outfile: 'assets/' + name + '.js',
    minify: true,
    metafile: true,
    bundle: true,
    platform: 'browser',
    format: 'iife',
    target: 'es2022',
    legalComments: 'inline',
    plugins,
  });
  for (const f in result.metafile.inputs) {
    if (name === 'engine' && /^(lab|reference)\//.test(f)) throw Error(f);
    if (!f.startsWith('node_modules/')) continue;
    const root = f.match(/^node_modules\/(?:@[^/]+\/)?[^/]+/)[0];
    const file = fs.readdirSync(root).find((x) => /^license/i.test(x));
    if (!file) throw Error(root);
    licenses.add(root + '\n' + fs.readFileSync(root + '/' + file, 'utf8'));
  }
}
fs.writeFileSync('assets/NOTICE.txt', [...licenses].sort().join('\n\n'));
