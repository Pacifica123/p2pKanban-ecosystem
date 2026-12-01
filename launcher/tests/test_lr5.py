"""L-R5 acceptance oracle, explicit compose-down regression, no host mutations."""
from __future__ import annotations
import copy
import shutil
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch
import uuid

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import accept_lr as a
from launcher_app import discovery, management as m, runner
import test_management


class DownRegression(unittest.TestCase):
    def setUp(self):
        # Reuse the L-R4 fixture, not its test methods.
        fixture = test_management.ManagementTest()
        fixture.setUp()
        self.addCleanup(fixture.doCleanups)
        self.f = fixture
        f = self.f
        f.saved['status'] = 'stopped'
        f.saved['appVersion'] = '1.0.0-beta.10'
        compose = f.runtime / 'deploy/bootstrap/compose.yaml'
        compose.parent.mkdir(parents=True)
        compose.write_text('services: {}\n')
        f.write()

    def run_for(self, *, engine='engine-1', labels=True, local=True, missing=False, leftover=False):
        underlying = self.f.run_for(identity=engine, volume_only=True, local_engine=local)
        def run(argv, timeout):
            if argv[:3] == ['docker','volume','ls'] and missing:
                return 0, sorted(discovery.VOLUMES)[0], ''
            if argv[:2] == ['docker','ps'] and leftover:
                # Malformed inventory must fail closed.
                return 0, 'bad-container', ''
            if argv[:3] == ['docker','volume','inspect']:
                return 0, '\n'.join('\t'.join(map(json.dumps, [n, 'local', discovery.PROJECT if labels else 'other', n[len(discovery.PROJECT)+1:]])) for n in sorted(discovery.VOLUMES)), ''
            return underlying(argv, timeout)
        return run

    def test_down_is_stopped_and_start_routes(self):
        run = self.run_for()
        self.assertEqual(discovery.web(run)['state'], 'unknown')
        observed = m.observe_web(run)
        self.assertEqual(observed['state'], 'stopped')
        info = m.select(None, 'web', observed, run)
        self.assertEqual(info['route'], 'runtime')
        cmd = runner.action_command(None, info['entry'], 'start', dry_run=True)
        self.assertIsNone(runner.guard_action(cmd, True, run))
        self.assertIsNone(runner.guard_action(cmd, False, run))
        self.assertIn('--no-build', cmd['argv'])
        self.assertEqual(cmd['cwd'], str(self.f.runtime))
        self.assertIsNone(next((x for x in info['entry']['actions'] if x['id']=='install'), None))

    def test_down_foreign_or_missing_evidence(self):
        for kwargs in ({'engine':'foreign'}, {'labels':False}, {'local':False}, {'missing':True}, {'leftover':True}):
            with self.subTest(kwargs=kwargs):
                run = self.run_for(**kwargs)
                self.assertEqual(m.observe_web(run)['state'], 'unknown')
        for status in ('running', 'starting', 'failed', None):
            self.f.saved['status'] = status; self.f.write()
            self.assertEqual(m.observe_web(self.run_for())['state'], 'unknown')
        self.f.saved['status']='stopped'; self.f.marker['phase']='pending'; self.f.write()
        self.assertEqual(m.observe_web(self.run_for())['state'], 'unknown')

    def test_down_without_source_or_with_path_escape(self):
        (self.f.runtime/'deploy/bootstrap/compose.yaml').unlink()
        self.assertEqual(m.observe_web(self.run_for())['state'], 'unknown')
        self.f.saved['activeSourceRoot'] = '/tmp/other'; self.f.write()
        self.assertEqual(m.observe_web(self.run_for())['state'], 'unknown')


def observation(stage='before', boot='first'):
    containers = {s:{'id':s+'-old','image':s+'-image'} for s in a.SERVICES}
    return {'stage': stage, 'bootId':boot, 'runtime':'/runtime', 'inventory':{'engine':'engine','volumes':{'data':{'created':'1'}},'containers':containers},
            'release':{'tag':'tag','port':8082,'historyDigest':'digest'},'abl':{'version':'1','binarySha256':'hash'},
            'database':{'systemIdentifier':'123','canaryIdentity':'digest'}}


class AcceptanceOracle(unittest.TestCase):
    def setUp(self):
        self.base = observation()
        self.switched = observation('switched')
        self.rebooted = observation('rebooted','second')
        self.stopped = observation('stopped','second')
        self.stopped['inventory']['containers'] = {}; self.stopped['database'] = None
        self.restarted = observation('restarted','second')
        for s,c in self.restarted['inventory']['containers'].items(): c['id']=s+'-new'

    def test_all_transitions(self):
        for prev, cur in zip([self.base,self.switched,self.rebooted,self.stopped], [self.switched,self.rebooted,self.stopped,self.restarted]):
            a.compare(self.base,cur,prev)

    def test_reject_no_reboot_wrong_order_and_extra_reboot(self):
        for current,previous in [(observation('rebooted'),self.switched),(self.rebooted,self.base),(observation('stopped','third'),self.rebooted)]:
            with self.assertRaises(a.Rejected): a.compare(self.base,current,previous)

    def test_reject_data_image_container_volume_and_abl_drift(self):
        for key, subkey in [('database','canaryIdentity'),('database','systemIdentifier'),('release','historyDigest'),('abl','binarySha256'),('inventory','engine'),('inventory','volumes')]:
            current=copy.deepcopy(self.rebooted); current[key][subkey]='different'
            with self.subTest(key=key,subkey=subkey), self.assertRaises(a.Rejected): a.compare(self.base,current,self.switched)
        for key in ('id','image'):
            current=copy.deepcopy(self.rebooted); current['inventory']['containers']['web'][key]='different'
            with self.assertRaises(a.Rejected): a.compare(self.base,current,self.switched)
        with self.assertRaises(a.Rejected): a.compare(self.base,observation('restarted','second'),self.stopped)

    def test_reject_stopped_with_container_or_database(self):
        for field in ('containers','database'):
            current=copy.deepcopy(self.stopped)
            if field=='containers': current['inventory'][field]=self.base['inventory'][field]
            else: current[field]=self.base[field]
            with self.assertRaises(a.Rejected): a.compare(self.base,current,self.rebooted)

    def test_database_query_readonly_only_synthetic_title(self):
        canary=str(uuid.uuid4())
        with patch.object(a,'docker',return_value='123\n1:'+'a'*32) as docker:
            result=a.database('container',canary)
            query=docker.call_args.args[-1]
            self.assertIn('BEGIN READ ONLY',query)
            self.assertIn('LR5-'+canary,query)
            self.assertNotIn('password',query.lower())
            self.assertEqual(result['systemIdentifier'],'123')
        for bad in ['123\n0:', '123\n2:'+'a'*32, 'not a cluster\n1:'+'a'*32]:
            with patch.object(a,'docker',return_value=bad), self.assertRaises(a.Rejected): a.database('container',canary)
        with patch.object(a,'docker') as docker, self.assertRaises(ValueError): a.database('container',"'; DROP TABLE cards;")
        docker.assert_not_called()

    def test_report_exclusive_and_private(self):
        with tempfile.TemporaryDirectory() as tmp:
            p=Path(tmp)/'report.json'; a.write_report(p,{'result':'PASS'})
            self.assertEqual(p.stat().st_mode & 0o777, 0o600)
            with self.assertRaises(FileExistsError): a.write_report(p,{'result':'FAIL'})
            self.assertEqual(json.loads(p.read_text()),{'result':'PASS'})

    def test_uts_root_requires_actual_copy(self):
        with tempfile.TemporaryDirectory() as tmp:
            base=Path(tmp)/'UserTestSpace'; old=base/'old'; (old/'launcher').mkdir(parents=True)
            (old/'ecosystem.json').write_text('{}'); (old/'launcher/launcher.py').write_text('')
            self.assertEqual(a.uts_root(old),old)
            with self.assertRaises(a.Rejected): a.uts_root(base)
            with self.assertRaises(a.Rejected): a.uts_root(base/'missing')
            link=base/'link'; link.symlink_to(old,target_is_directory=True)
            with self.assertRaises(a.Rejected): a.uts_root(link)


    def test_stage_driver_real_paths_mock_observations(self):
        with tempfile.TemporaryDirectory() as tmp:
            base=Path(tmp); standalone=base/'standalone'; standalone.mkdir()
            old=base/'UserTestSpace'/'old'; new=base/'UserTestSpace'/'new'
            for path in (old,new):
                (path/'launcher').mkdir(parents=True)
                (path/'ecosystem.json').write_text('{}')
                (path/'launcher/launcher.py').write_text('')
            session=base/'reports'
            observations={x['stage']:x for x in (self.base,self.switched,self.rebooted,self.stopped,self.restarted)}
            with patch.object(a,'HERE',standalone), patch.object(a.os,'getuid',return_value=session.parent.stat().st_uid or 1000), patch.object(a.management,'runtime_root',return_value=base/'runtime'), patch.object(a,'collect',side_effect=lambda stage,*_: observations[stage]):
                # CI container may be root: mock UID + stat only for session check.
                original_stat=Path.stat
                uid=a.os.getuid()
                def stat(path,*args,**kwargs):
                    result=original_stat(path,*args,**kwargs)
                    if path==session and result.st_uid!=uid:
                        import types
                        return types.SimpleNamespace(st_uid=uid,st_mode=result.st_mode)
                    return result
                with patch.object(Path,'stat',stat):
                    call=lambda stage,*extra:a.main([stage,'--session',str(session),*extra])
                    self.assertEqual(call('before','--old-uts',str(old),'--new-uts',str(new),'--canary',str(uuid.uuid4())),0)
                    self.assertEqual(call('switched'),1)
                    self.assertFalse((session/'switched.json').exists())
                    shutil.rmtree(old)
                    self.assertEqual(call('switched'),0)
                    self.assertEqual(call('rebooted'),1)
                    shutil.rmtree(new)
                    self.assertEqual(call('restarted'),1)
                    self.assertEqual(call('rebooted'),0)
                    self.assertEqual(call('stopped'),0)
                    self.assertEqual(call('restarted'),0)
                    self.assertEqual(call('restarted'),1)
                    self.assertEqual(len(list(session.glob('*.json'))),5)


if __name__ == '__main__': unittest.main()
