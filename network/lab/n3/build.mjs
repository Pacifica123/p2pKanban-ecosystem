import {build} from 'esbuild';
import {resolve} from 'node:path';
// Android source is pinned byte-for-byte. Its runtime imports use lab equivalents.
await build({
  stdin: {contents: `
    export * as A from './engine/src/features/roaming/merge';
    export * as B from './reference/android104/merge';
    export {mergeJournal} from './engine/src/features/roaming/journal';
  `,resolveDir:process.cwd()},
  plugins:[{name:'isolated',setup(b){
    b.onResolve({filter:/shared\/storage\/storage$/},()=>({path:resolve('lab/memory.ts')}));
    b.onResolve({filter:/^\.\.?\//},args=>{
      if(!args.importer.endsWith('/reference/android104/merge.ts'))return;
      return {path:resolve('engine/src/features/roaming',args.path+'.ts')};
    });
  }}],
  bundle:true, platform:'node', format:'cjs',target:'node18',outfile:'assets/n3.cjs',
  legalComments:'inline',minify:true
});
