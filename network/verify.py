"""Read-only by default. Refresh only after a rebuild in a scratch directory."""
import argparse, ast, json, shutil, subprocess
from lab import ROOT, page, routes, digest

def require(condition, message):
    if not condition:
        raise SystemExit('FAIL · '+message)

def inventory():
    files = [ROOT / f for f in ('cli.cjs','compare.py','lab.py','bundle.mjs','package.json','package-lock.json','tsconfig.json','VERSION','sources.json')]
    for scope in ('lab','assets','engine','baseline','reference'):
        files.extend(p for p in (ROOT/scope).rglob('*') if p.is_file()
                     and not {'target','node_modules','__pycache__'}.intersection(p.relative_to(ROOT).parts))
    return {p.relative_to(ROOT).as_posix():digest(p.read_bytes()) for p in sorted(files)}

def static(update):
    for p in ROOT.glob('*.py'):
        ast.parse(p.read_text('utf8'))
    sums=inventory()
    record=ROOT/'integrity.json'
    pinned=json.loads((ROOT/'sources.json').read_bytes())
    for item in pinned['mirrors']:
        require(sums[item['copy']]==item['sha256'],item['copy'])
    require(sums['baseline/suite.js']==pinned['baselineSuite'],'frozen harness')
    require(json.loads((ROOT/'board.json').read_bytes())['origin']['boardRevision']>=91,'board')
    files=routes()
    for v in ('assets','baseline'):
        prefix='/'+v+'/shell/'
        require(digest(files[prefix+'worker.js'][1])==sums[v+'/engine.js'],'worker')
        require(b'bridge.js' in files[prefix][1] and b'wss:' not in files[prefix][1],'shell isolation')
    for data in (page(False),files['/'][1]):
        require(b'__NETWORK_PAYLOAD__' not in data and b'/*NETWORK_UI*/' not in data,'HTML')
    field=files['/field'][1]
    require(sums['assets/field.js'].encode() in field and b'/*FIELD_CODE*/' not in field,'field')
    paired=files['/study'][1]
    require(b'__STUDY__' not in paired and b'/*STUDY_CODE*/' not in paired,'study template')
    for element in ('auto','plan','resume','save','matrix','manual'):
        require(('id="'+element+'"').encode() in paired,'missing batch control '+element)
    require(sums['baseline/n1.js']=='9cba7f75148602d8cfd51d2cd8214f5f7391f9dcbf7e35d9b14f13e543248e13','N2 must preserve N1 worker')
    for v in ('assets','baseline'):
        require(sums[v+('/n1.js' if v=='baseline' else '/engine.js')].encode() in paired,'paired worker')
    require(b'a.invalid' not in (ROOT/'assets/engine.js').read_bytes(),'fixture crossed into worker')
    if update:
        record.write_bytes((json.dumps(sums,indent=2)+'\n').encode())
    expected=json.loads(record.read_bytes())
    changed=[k for k in set(sums)|set(expected) if sums.get(k)!=expected.get(k)]
    require(not changed,'inventory '+', '.join(sorted(changed)))
    print('Network static OK ·',len(sums),'files · engine',sums['assets/engine.js'][:16])
    return sums

def runtime(node,sums,baseline):
    variant='baseline' if baseline else 'assets'
    result=subprocess.run([node,'cli.cjs']+(['--baseline'] if baseline else []),cwd=ROOT,
                          capture_output=True,timeout=80)
    require(result.returncode==0,result.stderr.decode('utf8','replace')[-600:])
    data=json.loads(result.stdout)
    require(data['sha256']==sums[variant+'/suite.js'],'wrong bundle')
    rows=data['rows']
    require([r['level'] for r in rows]==list(range(6)) and all(r['status']=='pass' for r in rows),'incomplete')
    l0,l1,l2,l3,l4,l5=[r['data'] for r in rows]
    for name in ['android-r87','engine']:
        sample=[r for r in l0 if r['variant']==name]
        require(len(sample)==6,'missing traces')
        if baseline or name=='android-r87':
            require([r['finish_ms'] for r in sample]==[10000,1520,10000,8912,10000,933],'r87 deadlines')
            require([r['first_ms'] for r in sample if r['mode']=='all']==[1071,495,544],'r87 EOSE')
        else:
            require([r['finish_ms'] for r in sample]==[10000,1520,10000,912,10000,933],'CLOSED deadlines')
            require(any(e['state']=='subscription_closed' and e['ms']==912 for e in sample[2]['ends']),'CLOSED outcome')
    require([r['bytes_each_way'] for r in l1['rows']]==[1024,65536,1048576],'bytes')
    require(l2['count']==250 and l3['count']==100 and l3['tamper_rejected'] and l3['wrong_key_rejected'],'codec')
    require(l4['received']==500 and l4['unique']==250 and l4['last_wins'],'journal')
    require(l5['quorum']==2 and l5['retry_same_wire'] and l5['recovery_verified'],'retry')
    require(len(l5['trials'])==2 and all(r['applied'] for r in l5['trials']),'delivery')
    if baseline:
        require(l5['trials'][1]['before_eose'] is False,'baseline changed')
    else:
        require(l5['transport']==dict(continuous_ms=30000,kept=4,partial_verified=1,quorum_ms=20,late_receipt_stable=True),'transport cases')
        require(l5['recovery']==dict(limits=[250,32,32,32,250,32,250],late_rank=41,expanded=33),'N2 recovery')
        require(l5['trials'][1]['before_eose'] is True,'send queued behind pull')
    print('L0–L5 OK ·',variant,'· first RX ms',[r['first_rx_ms'] for r in l5['trials']])

if __name__=='__main__':
    parser=argparse.ArgumentParser()
    modes=parser.add_mutually_exclusive_group()
    for opt in ('static','strict','refresh'):
        modes.add_argument('--'+opt,action='store_true')
    args=parser.parse_args()
    sums=static(args.refresh)
    if not (args.static or args.refresh):
        node=shutil.which('node')
        if node and int(subprocess.check_output([node,'-p','process.versions.node.split(".")[0]']))>=18:
            subprocess.run([node,'lab/plan-tests.mjs'],cwd=ROOT,check=True,timeout=15)
            subprocess.run([node,'lab/n3/run.mjs','--check'],cwd=ROOT,check=True,timeout=20)
            for baseline in (True,False):
                runtime(node,sums,baseline)
        else:
            require(not args.strict,'Node 18+ required for CLI')
            print('SKIP L0–L5 · Node 18+ unavailable. Use the browser suite.')
