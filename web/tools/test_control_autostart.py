"""L-R3: isolated filesystem, synthetic systemd/Docker, real loopback socket race."""
from __future__ import annotations

import contextlib
import io
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import urllib.request
from pathlib import Path
from unittest import mock

import container_bootstrap as b
import control_autostart as a
import persistent_runtime as p
import update_control_plane as control
from test_runtime_adoption import source, container, TAG, VERSION


@unittest.skipUnless(sys.platform.startswith("linux"), "L-R3 targets Linux/systemd")
class ControlAutostartTests(unittest.TestCase):
    def setUp(self):
        self.stack = contextlib.ExitStack()
        self.addCleanup(self.stack.close)
        self.tmp = Path(self.stack.enter_context(tempfile.TemporaryDirectory(prefix='lr3-test-')))
        self.root = self.tmp / 'data/p2pkanban/web'
        self.checkout = self.tmp / 'repo/UserTestSpace/new/web'
        source(self.root)
        source(self.checkout)
        self.root.chmod(0o700)
        self.value = p.new_marker(b, self.root, 'engine-A', 'ready')
        b.write_json_object(self.root / p.MARKER, self.value, private=True)
        self.state = {'status': 'running', 'appVersion': VERSION, 'imageTag': TAG,
                      'webPort': 8082, 'bindAddress': '127.0.0.1'}
        b.write_state(self.root, self.state)
        self.config = {'schema': a.SCHEMA, 'root': str(self.root), 'engineId': 'engine-A', 'dockerHost': 'unix:///run/docker.sock'}
        b.write_json_object(self.root / a.CONFIG, self.config, private=True)
        self.unit = self.tmp / 'config/systemd/user' / a.UNIT
        self.stack.enter_context(mock.patch.object(a, 'unit_path', return_value=self.unit))
        self.stack.enter_context(mock.patch.object(p, 'runtime_root', return_value=self.root))
        self.stack.enter_context(mock.patch.object(p, 'engine', return_value='engine-A'))
        self.stack.enter_context(mock.patch.object(a, 'local_endpoint', return_value=self.config['dockerHost']))
        self.stack.enter_context(mock.patch.object(a, 'linger', return_value=True))
        self.stack.enter_context(mock.patch.object(a.shutil, 'which', return_value='/usr/bin/tool'))
        self.stack.enter_context(mock.patch.object(b, 'http_ready', return_value=True))
        self.health = self.stack.enter_context(mock.patch.object(b, 'update_control_health', return_value={}))
        self.port = self.stack.enter_context(mock.patch.object(b, 'is_port_available', return_value=True))
        self.containers = {s: container(s, self.checkout, self.checkout) for s in p.SERVICES}
        self.inventory = self.stack.enter_context(mock.patch.object(p, 'inventory', side_effect=lambda *x: [c['Id'] for c in self.containers.values()]))
        self.capture = self.stack.enter_context(mock.patch.object(p, 'capture', side_effect=self.inspect))
        # No real Docker or service calls in tests.
        self.stack.enter_context(mock.patch.object(b, 'run_capture', side_effect=AssertionError('unexpected Docker CLI')))
        self.commands = []
        self.active = False
        self.fragment = None
        self.dropins = ''
        self.system = self.stack.enter_context(mock.patch.object(a, 'systemctl', side_effect=self.fake_systemctl))

    def inspect(self, _b, _root, *args):
        self.assertEqual(args[0], 'inspect')
        return json.dumps(list(self.containers.values()))

    def fake_systemctl(self, *args, **kwargs):
        self.commands.append(args)
        out = ''
        if args[0] == 'show':
            if '--property=FragmentPath' in args:
                out = str(self.fragment or (self.unit if self.unit.exists() else ''))
            elif '--property=DropInPaths' in args:
                out = self.dropins
            else:
                out = f'LoadState=loaded\nUnitFileState=enabled\nActiveState=active\nSubState=running\nFragmentPath={self.unit}\n'
        if args[0] == 'is-active':
            out = 'active' if self.active else 'inactive'
        return subprocess.CompletedProcess(args, 0, out, '')

    def install(self, dry=False):
        with contextlib.redirect_stdout(io.StringIO()):
            return a.install(self.root, self.value, dry_run=dry)

    def ready_health(self):
        return {'controlVersion': '1.3.0', 'projectRoot': str(self.root),
                'scriptSha256': b.file_sha256(self.root / b.UPDATE_CONTROL_RELATIVE_PATH)}

    def test_enable_installs_only_helper_config_unit(self):
        before = {str(f.relative_to(self.root)): f.read_bytes() for f in self.root.rglob('*') if f.is_file()}
        self.assertEqual(self.install(), 0)
        self.assertEqual(self.unit.read_text(), a.unit_text(self.root))
        self.assertIn(('enable', '--now', a.UNIT), self.commands)
        self.assertEqual((self.root / a.HELPER).read_bytes(), (a.SOURCE_ROOT / a.HELPER).read_bytes())
        for path, data in before.items():
            if path != str(a.CONFIG):
                self.assertEqual((self.root / path).read_bytes(), data, path)
        self.assertEqual(b.read_json_object(self.root / a.CONFIG), self.config)
        self.assertFalse((self.root.parent / '.web-operation.lock').exists())
        self.inventory.assert_not_called()
        self.active = True
        self.assertEqual(self.install(), 0)  # idempotent while already running

    def test_dry_run_does_not_write_or_enable(self):
        self.assertEqual(self.install(True), 0)
        self.assertFalse(self.unit.exists())
        self.assertFalse((self.root / a.HELPER).exists())
        self.assertFalse(any(c[0] in {'enable', 'daemon-reload'} for c in self.commands))

    def test_no_linger_no_install(self):
        with mock.patch.object(a, 'linger', return_value=False):
            with self.assertRaisesRegex(b.BootstrapError, 'enable-linger'):
                self.install()
        self.assertFalse(self.unit.exists())

    def test_foreign_unit_and_dropins_refused(self):
        self.unit.parent.mkdir(parents=True)
        self.unit.write_text('foreign unit')
        with self.assertRaises(b.BootstrapError):
            self.install()
        self.assertEqual(self.unit.read_text(), 'foreign unit')
        self.unit.unlink()
        self.dropins = '/tmp/other.conf'
        with self.assertRaisesRegex(b.BootstrapError, 'drop-ins'):
            self.install()
        self.assertFalse(self.unit.exists())

    def test_wrong_fragment_after_reload_never_enables(self):
        original = self.fake_systemctl
        def changed(*args, **kw):
            if args[0] == 'daemon-reload':
                self.fragment = self.tmp / 'different.service'
            return original(*args, **kw)
        self.system.side_effect = changed
        with self.assertRaisesRegex(b.BootstrapError, 'daemon-reload'):
            self.install()
        self.assertNotIn(('enable', '--now', a.UNIT), self.commands)

    def test_active_other_helper_version_not_replaced(self):
        self.install()
        (self.root / a.HELPER).write_text('different')
        self.active = True
        with self.assertRaisesRegex(b.BootstrapError, 'активен'):
            self.install()
        self.assertEqual((self.root / a.HELPER).read_text(), 'different')

    def test_pending_refused(self):
        self.value['phase'] = 'pending'
        b.write_json_object(self.root / p.MARKER, self.value, private=True)
        with self.assertRaisesRegex(b.BootstrapError, 'ready'):
            self.install()
        self.assertEqual(a.recovery_step(self.root), ('runtime absent/pending', None))
        self.inventory.assert_not_called()

    def test_recover_after_checkout_removed(self):
        self.install()
        shutil.rmtree(self.checkout.parent.parent)
        child = mock.Mock()
        child.poll.return_value = None
        def launch(argv, **kwargs):
            self.assertEqual(Path(argv[2]), self.root / a.HELPER)
            self.assertEqual(argv[-1], 'serve')
            self.assertEqual(kwargs['cwd'], self.root)
            self.assertTrue((self.root.parent / '.web-operation.lock').exists())
            self.health.return_value = self.ready_health()
            return child
        with mock.patch.object(a.subprocess, 'Popen', side_effect=launch) as popen:
            self.assertEqual(a.recovery_step(self.root), ('control ready', child))
            self.assertEqual(a.recovery_step(self.root, child), ('control ready', child))
            self.assertEqual(popen.call_count, 1)
        self.assertFalse((self.root.parent / '.web-operation.lock').exists())

    def test_running_control_never_replaced(self):
        self.health.return_value = self.ready_health()
        with mock.patch.object(a.subprocess, 'Popen') as launch:
            self.assertEqual(a.recovery_step(self.root), ('control ready', None))
        launch.assert_not_called()
        self.inventory.assert_not_called()

    def test_intentional_stop_reset_no_restart(self):
        with mock.patch.object(a.subprocess, 'Popen') as launch:
            for status in ('stopped', 'starting', 'failed', None):
                b.write_state(self.root, {**self.state, 'status': status})
                self.assertEqual(a.recovery_step(self.root)[0], 'deployment not running by intent')
            b.remove_state(self.root)
            self.assertEqual(a.recovery_step(self.root)[0], 'deployment not running by intent')
        launch.assert_not_called()
        self.inventory.assert_not_called()

    def test_foreign_port_not_evicted(self):
        self.port.return_value = False
        with mock.patch.object(a.subprocess, 'Popen') as launch, mock.patch.object(b, 'stop_any_p2p_update_control') as stop:
            self.assertEqual(a.recovery_step(self.root), ('control port occupied; no eviction', None))
        stop.assert_not_called()
        launch.assert_not_called()

    def test_active_or_stale_operation_lock_blocks(self):
        with p.operation_lock(b, self.root), mock.patch.object(a.subprocess, 'Popen') as launch:
            with self.assertRaisesRegex(b.BootstrapError, 'Runtime занят'):
                a.recovery_step(self.root)
            launch.assert_not_called()
        self.inventory.assert_not_called()

    def test_wrong_engine_and_docker_not_ready_block(self):
        with mock.patch.object(p, 'engine', return_value='engine-B'), mock.patch.object(a.subprocess, 'Popen') as launch:
            with self.assertRaisesRegex(b.BootstrapError, 'daemon изменился'):
                a.recovery_step(self.root)
            launch.assert_not_called()
        self.containers['backend']['State']['Health']['Status'] = 'starting'
        with mock.patch.object(a.subprocess, 'Popen') as launch:
            with self.assertRaisesRegex(b.BootstrapError, 'ещё не готов'):
                a.recovery_step(self.root)
            launch.assert_not_called()
        self.containers['backend']['State']['Health']['Status'] = 'healthy'
        a.deployment_ready(self.root, self.state)

    def test_wrong_mount_or_image_or_bind_block(self):
        self.containers['backend']['Mounts'][0]['Name'] = 'other-volume'
        with self.assertRaises(b.BootstrapError):
            a.deployment_ready(self.root, self.state)
        self.containers['backend'] = container('backend', self.checkout, self.checkout)
        self.containers['web']['Config']['Image'] = 'wrong:latest'
        with self.assertRaises(b.BootstrapError):
            a.deployment_ready(self.root, self.state)
        self.containers['web'] = container('web', self.checkout, self.checkout)
        self.containers['gateway']['NetworkSettings']['Ports']['8080/tcp'][0]['HostIp'] = '192.168.1.1'
        with self.assertRaises(b.BootstrapError):
            a.deployment_ready(self.root, self.state)

    def test_child_exit_is_retried(self):
        dead = mock.Mock()
        dead.poll.return_value = 1
        live = mock.Mock()
        live.poll.return_value = None
        def launch(*args, **kwargs):
            self.health.return_value = self.ready_health()
            return live
        with mock.patch.object(a.subprocess, 'Popen', side_effect=launch) as popen:
            self.assertEqual(a.recovery_step(self.root, dead), ('control ready', live))
            popen.assert_called_once()

    def test_normal_sigterm_releases_recovery_lock(self):
        old = signal.getsignal(signal.SIGTERM)
        try:
            with mock.patch.dict(os.environ, {}, clear=False), mock.patch.object(a, "deployment_ready", side_effect=lambda *args: signal.raise_signal(signal.SIGTERM)):
                with self.assertRaises(SystemExit) as exc:
                    a.supervise(self.root)
                self.assertEqual(exc.exception.code, 0)
        finally:
            signal.signal(signal.SIGTERM, old)
        self.assertFalse((self.root.parent / ".web-operation.lock").exists())

    def test_service_environment_pins_endpoint(self):
        with mock.patch.dict(os.environ, {'DOCKER_CONTEXT': 'other', 'DOCKER_HOST': 'tcp://other', 'NO_PROXY': 'example.invalid'}, clear=False):
            a.service_environment(self.root)
            self.assertNotIn('DOCKER_CONTEXT', os.environ)
            self.assertEqual(os.environ['DOCKER_HOST'], self.config['dockerHost'])
            self.assertEqual(os.environ['XDG_DATA_HOME'], str(self.root.parents[1]))
            self.assertIn('127.0.0.1', os.environ['NO_PROXY'])

    def test_verify_ready_requires_live_control_and_daemon(self):
        self.install()
        with contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(a.status(self.root, self.value, require_ready=True), 1)
        self.assertFalse(json.loads(out.getvalue())['verifiedReady'])
        self.health.return_value = self.ready_health()
        with mock.patch.dict(os.environ, {}, clear=False), contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(a.status(self.root, self.value, require_ready=True), 0)
        self.assertTrue(json.loads(out.getvalue())['verifiedReady'])

    def test_unit_path_escapes_systemd_expansions(self):
        arg = a.exec_arg(Path('/tmp/a b/%x/$HOME/"quote"'))
        self.assertEqual(arg, '"/tmp/a b/%%x/$$HOME/\\"quote\\""')
        with self.assertRaises(b.BootstrapError):
            a.exec_arg('/tmp/a\nb')

    def test_real_socket_conflict_does_not_write_control_state(self):
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            sock.listen()
            port = sock.getsockname()[1]
            with mock.patch.object(b, 'DEFAULT_UPDATE_CONTROL_PORT', port), mock.patch.object(control, 'ControlApplication') as app:
                with self.assertRaises(OSError):
                    a.serve(self.root)
                app.assert_not_called()
        self.assertFalse((self.root / control.CONTROL_STATE).exists())

    def test_real_http_control_child_health(self):
        # Real ephemeral port; no persistent 8765 listener, Docker or HTTP mutations.
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        real_server = control.ThreadingHTTPServer
        servers = []
        def make(*args, **kwargs):
            server = real_server(*args, **kwargs)
            servers.append(server)
            return server
        with mock.patch.object(b, 'DEFAULT_UPDATE_CONTROL_PORT', port), mock.patch.object(control, 'ThreadingHTTPServer', side_effect=make):
            thread = threading.Thread(target=a.serve, args=(self.root,), daemon=True)
            thread.start()
            try:
                deadline = time.monotonic() + 3
                health = None
                while time.monotonic() < deadline:
                    try:
                        with urllib.request.urlopen(f'http://127.0.0.1:{port}/health', timeout=0.2) as response:
                            health = json.load(response)
                        break
                    except OSError:
                        time.sleep(0.03)
                self.assertIsNotNone(health)
                self.assertEqual(health['projectRoot'], str(self.root))
                self.assertNotIn('sessionToken', health)
            finally:
                if servers:
                    servers[0].shutdown()
                thread.join(3)
            self.assertFalse(thread.is_alive())


if __name__ == '__main__':
    unittest.main()
