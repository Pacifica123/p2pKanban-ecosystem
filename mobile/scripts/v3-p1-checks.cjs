// Devctl-safe P1 checks. No npm install/network or generated files.
// A missing TypeScript compiler is a failed release gate.
const fs = require('node:fs');
const path = require('node:path');
const {spawnSync} = require('node:child_process');
const root = path.resolve(__dirname, '..');
const candidates = [
  process.env.V3_TYPESCRIPT_PATH,
  path.join(root, 'node_modules', 'typescript'),
  path.join(path.dirname(path.dirname(process.execPath)), 'lib', 'node_modules', 'typescript'),
].filter(Boolean);
let compiler, compilerPath;
for (const candidate of candidates) {
  try { compiler = require(candidate); compilerPath = require.resolve(candidate); break; }
  catch { /* try next */ }
}
if (!compiler) {
  console.log('FAIL: P1 transport/trace TypeScript probes require local or global TypeScript; no dependencies were installed.');
  console.log('After npm ci: node scripts/v3-p1-checks.cjs; npm run typecheck; npm test -- --runInBand');
  process.exit(1);
}
for (const file of [
  'src/features/roaming/nostrRelay.ts',
  'src/features/roaming/journal.ts',
  'src/features/roaming/service.ts',
  'src/features/localFirst/useLocalBoard.ts',
  'src/shared/debug/pullTrace.ts',
  'src/features/roaming/nostrRelay.test.ts',
  'src/features/roaming/nostrRelay.budget.test.ts',
  'src/features/roaming/replica.regression.test.ts',
]) {
  const source = fs.readFileSync(path.join(root, file), 'utf8');
  const result = compiler.transpileModule(source, {
    fileName: file,
    reportDiagnostics: true,
    compilerOptions: {target: compiler.ScriptTarget.ES2020, module: compiler.ModuleKind.CommonJS, jsx: compiler.JsxEmit.ReactJSX},
  });
  const errors = (result.diagnostics || []).filter(d => d.category === compiler.DiagnosticCategory.Error);
  if (errors.length) {
    for (const diagnostic of errors) console.error(`${file}: ${compiler.flattenDiagnosticMessageText(diagnostic.messageText, '\n')}`);
    process.exit(1);
  }
}
console.log('PASS: 8 changed TypeScript sources transpile (syntax only; not a typecheck).');
for (const script of ['v3-p1-delivery-probe.cjs', 'v3-pull-trace-probe.cjs']) {
  const res = spawnSync(process.execPath, [path.join(root, 'scripts', script)], {
    cwd: root,
    env: {...process.env, V3_TYPESCRIPT_PATH: path.dirname(compilerPath).endsWith('typescript') ? path.dirname(compilerPath) : compilerPath},
    encoding:'utf8',
    maxBuffer: 8 * 1024 * 1024,
  });
  if (res.status !== 0 || res.error) {
    console.error(`FAIL: ${script}`, res.error || '', res.stdout || '', res.stderr || '');
    process.exit(1);
  }
  console.log(`PASS: ${script} (controlled dependencies; not Android) `);
}
