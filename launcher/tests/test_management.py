"""L-R4 routing regression tests: isolated runtime, fake Docker/pacman only."""
from __future__ import annotations
import json
import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from launcher_app import abl_installed, discovery, entry, management as m, paths, remote, runner, state, view
from test_discovery import ROOT, HOST, TAG, docker_run

discovery_web = discovery.web
runtime_check = m.runtime_check


class ManagementTest(unittest.TestCase):
    def setUp(self):
        # Runtime fixtures must be outside any checkout. Keep production
        # source-tree guards active, even when CI sets TMPDIR inside .git.
        parent = Path(tempfile.gettempdir()).resolve()
        if any((p / ".git").exists() for p in (parent, *parent.parents)):
            candidates = [Path("/tmp"), Path("/var/tmp"), Path.home()]
            parent = next((p for p in candidates if p.is_dir() and os.access(p, os.W_OK)
                           and not any((d / ".git").exists() for d in (p, *p.parents))), None)
            if parent is None:
                self.skipTest("No temporary runtime directory outside a checkout")
        self.tmp = tempfile.TemporaryDirectory(dir=parent)
        self.addCleanup(self.tmp.cleanup)
        self.base = Path(self.tmp.name)
        env = patch.dict(os.environ, {'XDG_DATA_HOME': str(self.base / 'data'), 'LOCALAPPDATA': str(self.base / 'data'),
                                     'P2PKANBAN_LAUNCHER_HOME': str(self.base / 'launcher-home'),
                                     'DOCKER_HOST': '', 'DOCKER_CONTEXT': ''})
        env.start(); self.addCleanup(env.stop)
        self.runtime = m.runtime_root()
        self.runtime.mkdir(parents=True, mode=0o700)
        self.runtime.chmod(0o700)
        for name in m.SCRIPTS:
            p = self.runtime / name
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text('# test fixture only\n')
        (self.runtime / '.dev-bootstrap').mkdir()
        self.marker = dict(schema=m.SCHEMA, root=str(self.runtime), composeProject=discovery.PROJECT,
                           phase='ready', engineId='engine-1')
        self.saved = dict(webPort=8082, imageTag=TAG, bindAddress='127.0.0.1')
        self.write()

    def write(self):
        (self.runtime / m.MARKER).write_text(json.dumps(self.marker))
        (self.runtime / '.dev-bootstrap/container-stack.json').write_text(json.dumps(self.saved))

    def run_for(self, identity='engine-1', **kw):
        underlying, calls = docker_run(**kw)
        def run(argv, timeout):
            if argv[:2] == ['docker', 'info']:
                return 0, identity + '\n', ''
            return underlying(argv, timeout)
        return run

    def choose(self, root=None, component='web', **kw):
        run = self.run_for(**kw)
        return m.select(root, component, getattr(discovery, component)(run), run)

    def test_same_runtime_from_two_copies_and_standalone(self):
        copy = self.base / 'copy'
        (copy / 'web').mkdir(parents=True)
        shutil.copy(ROOT / 'web/launcher.json', copy / 'web/launcher.json')
        (copy / 'web/bootstrap.py').write_text('raise RuntimeError("wrong checkout")')
        for root in (ROOT, copy, None):
            info = self.choose(root)
            self.assertEqual(info['route'], 'runtime')
            self.assertIsNone(info['block'])
            self.assertIsNone(entry.find_action(info['entry'], 'install'))
            for action, expected in [('start','start'),('stop','stop'),('update','update'),('rollback','rollback'),
                                     ('remove','reset'),('status','status'),('doctor','doctor'),('logs','logs')]:
                command = runner.action_command(root, info['entry'], action)
                self.assertEqual(command['cwd'], str(self.runtime))
                self.assertEqual(command['argv'][1:4], ['-B','bootstrap.py',expected])
                self.assertIsNone(runner.guard_action(command, False, self.run_for()))
        shutil.rmtree(copy)
        self.assertEqual(self.choose(None)['target'], str(self.runtime))

    def test_stopped_and_unhealthy_stack(self):
        for mode in ('stopped', 'unhealthy'):
            info = self.choose(mode=mode)
            self.assertEqual(info['route'], 'runtime')
            command = runner.action_command(None, info['entry'], 'start', {'port': 8089}, True)
            self.assertIn('--no-build', command['argv'])
            self.assertIn('--dry-run', command['argv'])
            self.assertIn('8089', command['argv'])
            self.assertIsNone(runner.guard_action(command, True, self.run_for(mode=mode)))

    def test_block_bad_runtime_or_docker(self):
        for opts in ({'identity':'wrong'}, {'local_engine':False}, {'mode':'partial'}, {'tag':'wrong'}, {'port':8083}):
            self.assertIsNotNone(self.choose(**opts)['block'], opts)
        self.marker['phase'] = 'pending'; self.write()
        self.assertIsNotNone(self.choose(ROOT)['block'])
        self.marker['phase'] = 'ready'; self.write()
        (self.runtime / 'bootstrap.py').unlink()
        self.assertIsNotNone(self.choose(ROOT)['block'])

    def test_guard_rechecks_and_never_redirects_stale_command(self):
        info = self.choose()
        command = runner.action_command(None, info['entry'], 'remove', dry_run=True)
        for opts in ({'identity':'wrong'}, {'tag':'wrong'}, {'mode':'empty'}):
            self.assertIsNotNone(runner.guard_action(command, True, self.run_for(**opts)))
        self.assertIsNotNone(runner.guard_action({**command, 'cwd':str(ROOT / 'web')}, True, self.run_for()))
        checkout = {**command, 'route':'checkout', 'cwd':str(ROOT / 'web')}
        self.assertIsNotNone(runner.guard_action(checkout, True, self.run_for()))

    def test_reset_runtime_allows_fresh_install_not_start(self):
        self.saved = {}; self.write()
        info = self.choose(mode='empty')
        self.assertEqual(info['route'], 'runtime')
        self.assertEqual({a['id'] for a in info['entry']['actions']}, {'install','status','doctor'})
        cmd = runner.action_command(None, info['entry'], 'install', dry_run=True)
        self.assertIsNone(runner.guard_action(cmd, True, self.run_for(mode='empty')))
        self.assertIsNotNone(runner.guard_action(cmd, True, self.run_for()))

    def test_abl_native_without_checkout_and_update_with_checkout(self):
        for root in (None, ROOT):
            info = self.choose(root, 'abl')
            self.assertEqual(info['route'], 'package')
            for action in ('status','launch','remove'):
                cmd = runner.action_command(root, info['entry'], action)
                self.assertEqual(cmd['cwd'], str(paths.LAUNCHER_DIR))
                self.assertEqual(cmd['argv'][1:4], ['-B','launcher_app/abl_installed.py',action])
                self.assertIsNone(runner.guard_action(cmd, False, self.run_for()))
            if root:
                cmd = runner.action_command(root, info['entry'], 'update')
                self.assertEqual(cmd['cwd'], str(ROOT / 'abl'))
                self.assertEqual(cmd['route'], 'checkout')
            else:
                self.assertIsNone(entry.find_action(info['entry'], 'update'))
            self.assertIsNone(entry.find_action(info['entry'], 'install'))

    def test_gui_model_installed_buttons_without_sources(self):
        def no_network(url): raise AssertionError(url)
        with patch.object(paths, 'ecosystem_root', return_value=None):
            value = state.build_state(None, remote.GlobalState(self.base/'g.json',no_network), offline=True,
                                      host=HOST, runner=lambda *_:(1,''), host_run=self.run_for())
        rows = {r['id']:r for r in value['components']}
        for key, route, expected in [('web','runtime',{'open','stop','update','rollback','remove'}),
                                     ('abl','package',{'launch','remove'})]:
            row = rows[key]; self.assertEqual(row['managementRoute'],route)
            plan = view.card_actions(row)
            ids = {x['id'] for x in plan['buttons']+plan['menu']}
            self.assertTrue(expected <= ids, ids)
            self.assertNotIn('install', ids)
            self.assertIn('@get', ids)

    def test_abl_native_remove_dry_run_and_unknown(self):
        installed = discovery.abl(self.run_for())
        with patch.object(discovery,'abl',return_value=installed), patch.object(abl_installed.subprocess,'call') as call:
            self.assertEqual(abl_installed.main(['remove','--dry-run']),0)
            call.assert_not_called()
        with patch.object(discovery,'abl',return_value={'state':'unknown'}), patch.object(abl_installed.subprocess,'call') as call:
            self.assertEqual(abl_installed.main(['remove']),2)
            call.assert_not_called()

    def test_abl_launch_rejects_unowned_binary(self):
        installed = discovery.abl(self.run_for())
        with patch.object(discovery,'abl',return_value=installed), patch.object(discovery,'capture',return_value=(0,'/usr/bin/other\n','')), patch.object(abl_installed.subprocess,'Popen') as launch:
            self.assertEqual(abl_installed.main(['launch']),2)
            launch.assert_not_called()

    def test_cli_executes_runtime_and_records_not_checkout(self):
        import launcher
        import contextlib
        import io
        from launcher_app import local
        stamp = self.base / 'executed.json'
        script = "import json,sys,pathlib\npathlib.Path(" + repr(str(stamp)) + ").write_text(json.dumps(sys.argv[1:]))\n"
        # Status output is valid protocol, both after action and standalone.
        script += "print(json.dumps(dict(schema='p2p-kanban-launcher-status/1',component='web',installed=True,running=True,version='1',revision=None,url=None,values={},detail='fixture',problems=[])))\n"
        (self.runtime/'bootstrap.py').write_text(script)
        run = self.run_for()
        original_guard = runner.guard_action
        with patch.object(paths,'ecosystem_root',return_value=None), patch.object(discovery,'web',side_effect=lambda *a: discovery_web(run)), patch.object(m,'runtime_check',side_effect=lambda observed, *a: runtime_check(observed,run)), patch.object(runner,'guard_action',side_effect=lambda cmd,dry: original_guard(cmd,dry,run)), contextlib.redirect_stdout(io.StringIO()):
            args = ['run','web','stop','--dry-run']
            self.assertEqual(launcher.main(args),0)
            self.assertEqual(json.loads(stamp.read_text()),['stop','--dry-run'])
            self.assertEqual(launcher.main(['run','web','stop']),0)
        receipt = local.read_registry(paths.registry_file())['installs']['web']
        self.assertEqual(receipt['lastAction']['action'],'stop')
        self.assertIsNone(receipt['root'])

    def test_assets_match_direction_entries(self):
        if not (ROOT / 'ecosystem.json').is_file():
            self.skipTest('standalone copy')
        for name in ('web','abl'):
            self.assertEqual((ROOT/name/'launcher.json').read_bytes(),(paths.LAUNCHER_DIR/'assets'/f'{name}-entry.json').read_bytes())


if __name__ == '__main__': unittest.main()
