#!/usr/bin/env python3
"""L-R2: regression tests with real filesystem and synthetic Docker/control state.

No real Docker, running node, 8765, pacman or user's runtime is touched.
"""
from __future__ import annotations

import contextlib
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import container_bootstrap as b
import persistent_runtime as p

ENGINE_IMPL = p.engine
WEB = Path(__file__).resolve().parents[1]
VERSION = '1.0.0-beta.10'
REVISION = '68c7d79968c3' + '0' * 28
TAG = f'{VERSION}-{REVISION[:12]}'
PROJECT = b.COMPOSE_PROJECT
DATA = PROJECT + '_postgres_data'
SECRETS = PROJECT + '_bootstrap_secrets'
BASE = '.dev-bootstrap/releases/lr2-legacy-base/source'
ACTIVE = '.dev-bootstrap/releases/active/source'


def source(path, version=VERSION):
    required = (str(b.COMPOSE_RELATIVE_PATH), 'backend/Cargo.toml', 'frontend/package.json',
                'deploy/bootstrap/gateway.Dockerfile', 'deploy/bootstrap/gateway.conf',
                'deploy/bootstrap/maintenance.html', *p.MANAGEMENT)
    for relative in required:
        target = path / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        if relative in p.MANAGEMENT:
            shutil.copy2(WEB / relative, target)
        else:
            target.write_text('fixture\n')
    (path / 'VERSION').write_text(version + '\n')


def container(service, active, gateway_old):
    images = {'postgres': 'postgres:16-alpine', 'bootstrap-init': 'alpine:3.20',
              'gateway': 'p2pkanban/gateway:local', 'backend': 'p2pkanban/backend:' + TAG,
              'web': 'p2pkanban/web:' + TAG}
    mounts = {'postgres': [('/var/lib/postgresql/data', DATA), ('/run/p2pkanban-secrets', SECRETS)],
              'backend': [('/run/p2pkanban-secrets', SECRETS)],
              'bootstrap-init': [('/run/p2pkanban-secrets', SECRETS)]}
    root = active if service in {'web', 'backend'} else gateway_old
    state = {'Status': 'exited', 'ExitCode': 0} if service == 'bootstrap-init' else {
        'Status': 'running', 'Running': True, 'Health': {'Status': 'healthy'}}
    return {'Id': 'container-' + service, 'Image': 'sha256:image-' + service,
            'State': state, 'Config': {'Image': images[service], 'Labels': {
                'com.docker.compose.project': PROJECT, 'com.docker.compose.service': service,
                'com.docker.compose.project.config_files': str(root / b.COMPOSE_RELATIVE_PATH),
                'com.docker.compose.project.working_dir': str(root / 'deploy/bootstrap')},
                'Env': ['TRANSPORTS__NOSTR__RELAYS=wss://example.invalid',
                        'TRANSPORTS__NOSTR__MIN_RELAY_ACKS=1', 'SECRET=not-copied']},
            'NetworkSettings': {'Ports': {'8080/tcp': [{'HostIp': '127.0.0.1', 'HostPort': '8082'}]} if service == 'gateway' else {}},
            'Mounts': [{'Type': 'volume', 'Name': name, 'Destination': dest} for dest, name in mounts.get(service, [])]}


class RuntimeAdoptionTests(unittest.TestCase):
    def setUp(self):
        self.stack = contextlib.ExitStack()
        self.addCleanup(self.stack.close)
        self.tmp = Path(self.stack.enter_context(tempfile.TemporaryDirectory(prefix='p2pkanban-lr2-test-')))
        self.legacy = self.tmp / 'repo/UserTestSpace/old/project/web'
        self.checkout = self.tmp / 'repo/UserTestSpace/new/project/web'
        self.active = self.legacy / ACTIVE
        self.root = self.tmp / 'data/p2pkanban/web'
        source(self.legacy, '1.0.0-beta.9')
        source(self.checkout, '2.1.0')
        source(self.active)
        (self.legacy / 'backend/.env.local').write_text('must not copy')
        (self.legacy / '.dev-bootstrap/update-control.json').write_text('{"sessionToken":"must not copy"}')
        (self.legacy / '.dev-bootstrap/backups/b1').mkdir(parents=True)
        self.backup = '.dev-bootstrap/backups/b1/p2pkanban.dump'
        (self.legacy / self.backup).write_bytes(b'original backup\x00')
        self.report = '.dev-bootstrap/update-reports/r1.json'
        (self.legacy / self.report).parent.mkdir(parents=True)
        (self.legacy / self.report).write_text('{}')
        self.state = {'status': 'running', 'appVersion': VERSION, 'imageTag': TAG,
                      'activeRevision': REVISION, 'activeSourceRoot': ACTIVE, 'webPort': 8082,
                      'bindAddress': '127.0.0.1', 'lastUpdateReport': self.report,
                      'releaseHistory': [{'previousSourceRoot': None, 'sourceRoot': ACTIVE,
                                          'previousImageTag': 'rollback-test', 'backup': self.backup}]}
        b.write_state(self.legacy, self.state)
        self.containers = {s: container(s, self.active, self.legacy) for s in p.SERVICES}
        self.stack.enter_context(mock.patch.object(p, 'runtime_root', return_value=self.root))
        self.stack.enter_context(mock.patch.object(p, 'engine', return_value='engine-A'))
        self.stack.enter_context(mock.patch.object(b, 'compose_service_container', side_effect=lambda _root, service, **kw: self.containers[service]))
        self.stack.enter_context(mock.patch.object(p, 'inventory', side_effect=lambda *a: [c['Id'] for c in self.containers.values()]))
        self.stack.enter_context(mock.patch.object(b, 'http_ready', return_value=True))
        # Fake control process ownership; record any operation, but no real sockets.
        self.owner = self.legacy
        self.control_calls = []
        self.stack.enter_context(mock.patch.object(b, 'any_update_control_health', side_effect=lambda: {'projectRoot': str(self.owner), 'controlVersion': 'test'} if self.owner else {}))
        self.stack.enter_context(mock.patch.object(b, 'is_port_available', side_effect=lambda *_: self.owner is None))
        self.stack.enter_context(mock.patch.object(b, 'update_control_health', side_effect=lambda root: {'controlVersion': 'test'} if self.owner == root else {}))
        def stop(*, expected_root=None):
            self.assertEqual(expected_root, self.owner)
            self.control_calls.append(('stop', self.owner))
            self.owner = None
        def start(root, *, strict=False, **kw):
            self.assertTrue(strict)
            self.control_calls.append(('start', root))
            self.owner = root
        self.stop = self.stack.enter_context(mock.patch.object(b, 'stop_any_p2p_update_control', side_effect=stop))
        self.start = self.stack.enter_context(mock.patch.object(b, 'ensure_update_control_plane', side_effect=start))
        # Prove adoption never calls mutation-capable general Docker runners.
        self.stack.enter_context(mock.patch.object(b, 'run_capture', side_effect=AssertionError('unexpected Docker command')))
        self.stack.enter_context(mock.patch.object(b, 'run_logged', side_effect=AssertionError('unexpected Docker mutation')))

    def adopt(self, dry=False):
        args = b.build_parser().parse_args(['adopt-running'] + (['--dry-run'] if dry else []))
        with contextlib.redirect_stdout(io.StringIO()):
            return b.command_adopt_running(args, self.checkout)

    def test_discovers_active_release_not_old_gateway_labels(self):
        found = p.discover(b, self.checkout)
        self.assertEqual(found['legacy'], self.legacy)
        self.assertEqual(found['active'], self.active)
        self.assertEqual(found['tag'], TAG)
        self.assertEqual(found['port'], 8082)
        self.assertEqual(found['relayEnv'], {'P2PKANBAN_NOSTR_RELAYS': 'wss://example.invalid', 'P2PKANBAN_NOSTR_MIN_RELAY_ACKS': '1'})

    def test_dry_run_does_not_create_root_or_stop_control(self):
        before = (self.legacy / b.STATE_RELATIVE_PATH).read_bytes()
        self.assertEqual(self.adopt(True), 0)
        self.assertFalse(self.root.parent.exists())
        self.assertEqual((self.legacy / b.STATE_RELATIVE_PATH).read_bytes(), before)
        self.assertEqual(self.control_calls, [])

    def test_migration_preserves_active_history_backup_and_old_root(self):
        self.assertEqual(self.adopt(), 0)
        value = p.marker(b, self.root)
        self.assertEqual(value['phase'], 'ready')
        self.assertEqual(self.owner, self.root)
        self.assertEqual(value['containers']['backend']['containerId'], 'container-backend')
        state = b.load_state(self.root)
        self.assertEqual(state['imageTag'], TAG)
        self.assertEqual(state['webPort'], 8082)
        self.assertEqual(state['activeRevision'], REVISION)
        self.assertEqual(state['activeSourceRoot'], ACTIVE)
        self.assertEqual(state['releaseHistory'][0]['previousSourceRoot'], BASE)
        self.assertEqual(state['releaseHistory'][0]['previousImageTag'], 'rollback-test')
        self.assertEqual((self.root / self.backup).read_bytes(), (self.legacy / self.backup).read_bytes())
        self.assertEqual(b.source_fingerprint(self.root / ACTIVE), b.source_fingerprint(self.active))
        self.assertEqual(b.read_version(self.root / BASE), '1.0.0-beta.9')
        self.assertFalse((self.root / 'backend/.env.local').exists())
        self.assertFalse((self.root / '.dev-bootstrap/update-control.json').exists())  # fake controller creates none
        self.assertEqual(b.load_state(self.legacy), self.state)
        self.assertEqual(self.control_calls, [('stop', self.legacy), ('start', self.root)])
        self.assertEqual(self.adopt(), 0)  # idempotent: no restart
        self.assertEqual(len(self.control_calls), 2)

    def test_base_source_active_without_release_history(self):
        (self.legacy / 'VERSION').write_text(VERSION)
        self.state.pop('activeSourceRoot')
        self.state.pop('lastUpdateReport')
        self.state['releaseHistory'] = []
        b.write_state(self.legacy, self.state)
        self.containers = {s: container(s, self.legacy, self.legacy) for s in p.SERVICES}
        self.assertEqual(self.adopt(), 0)
        self.assertEqual(b.load_state(self.root)['activeSourceRoot'], BASE)
        self.assertEqual(b.source_fingerprint(self.root / BASE), b.source_fingerprint(self.legacy))

    def test_wrong_mount_rejected_before_publication(self):
        self.containers['postgres']['Mounts'][0]['Destination'] = '/wrong'
        with self.assertRaisesRegex(b.BootstrapError, 'mounts'):
            self.adopt()
        self.assertFalse(self.root.exists())
        self.assertEqual(self.control_calls, [])

    def test_bind_mount_rejected(self):
        self.containers['backend']['Mounts'].append({'Type': 'bind', 'Source': '/tmp/legacy', 'Destination': '/x'})
        with self.assertRaisesRegex(b.BootstrapError, 'mounts'):
            self.adopt()
        self.assertFalse(self.root.exists())

    def test_mismatching_active_source_rejected(self):
        self.containers['web']['Config']['Labels']['com.docker.compose.project.config_files'] = str(self.legacy / b.COMPOSE_RELATIVE_PATH)
        with self.assertRaisesRegex(b.BootstrapError, 'разные active'):
            self.adopt()
        self.assertFalse(self.root.exists())

    def test_state_image_mismatch_rejected(self):
        b.write_state(self.legacy, dict(self.state, imageTag='different'))
        with self.assertRaisesRegex(b.BootstrapError, 'не согласованы'):
            self.adopt()
        self.assertFalse(self.root.exists())

    def test_stopped_unhealthy_container_rejected(self):
        self.containers['web']['State']['Health']['Status'] = 'unhealthy'
        with self.assertRaisesRegex(b.BootstrapError, 'не готов'):
            self.adopt()
        self.assertFalse(self.root.exists())

    def test_missing_backup_rejected_before_control_handoff(self):
        (self.legacy / self.backup).unlink()
        with self.assertRaisesRegex(b.BootstrapError, 'backup/report'):
            self.adopt()
        self.assertFalse(self.root.exists())
        self.assertEqual(self.control_calls, [])

    def test_active_update_lock_rejects_migration(self):
        (self.legacy / b.UPDATE_LOCK_RELATIVE_PATH).write_text('{}')
        with self.assertRaisesRegex(b.BootstrapError, 'update.lock'):
            self.adopt()
        self.assertFalse(self.root.exists())

    def test_busy_or_unrelated_control_rejected(self):
        b.write_json_object(self.legacy / '.dev-bootstrap/update-job.json', {'status': 'running'})
        with self.assertRaisesRegex(b.BootstrapError, 'выполняет обновление'):
            self.adopt()
        self.owner = self.tmp / 'foreign'
        with self.assertRaisesRegex(b.BootstrapError, 'другому runtime'):
            self.adopt()
        self.assertEqual(self.control_calls, [])

    def test_failed_control_handoff_pending_then_retry(self):
        actual_start = self.start.side_effect
        def fail(root, **kw):
            if root == self.root:
                raise b.BootstrapError('injected control failure')
            return actual_start(root, **kw)
        self.start.side_effect = fail
        with self.assertRaisesRegex(b.BootstrapError, 'pending'):
            self.adopt()
        self.assertEqual(p.marker(b, self.root)['phase'], 'pending')
        self.assertEqual(self.owner, self.legacy)
        self.assertEqual(b.load_state(self.legacy), self.state)
        args = b.build_parser().parse_args(['reset', '--yes'])
        with self.assertRaisesRegex(b.BootstrapError, 'pending'):
            p.dispatch(b, args, self.checkout, ['reset', '--yes'])
        self.start.side_effect = actual_start
        self.assertEqual(self.adopt(), 0)
        self.assertEqual(p.marker(b, self.root)['phase'], 'ready')

    def test_pending_copy_tampering_is_not_accepted(self):
        actual_start = self.start.side_effect
        def fail(root, **kw):
            if root == self.root:
                raise b.BootstrapError('injected control failure')
            return actual_start(root, **kw)
        self.start.side_effect = fail
        with self.assertRaisesRegex(b.BootstrapError, 'pending'):
            self.adopt()
        (self.root / self.backup).write_bytes(b'tampered')
        self.start.side_effect = actual_start
        before = list(self.control_calls)
        with self.assertRaisesRegex(b.BootstrapError, 'Контрольная сумма'):
            self.adopt()
        self.assertEqual(self.control_calls, before)
        self.assertEqual(p.marker(b, self.root)['phase'], 'pending')

    def test_remote_context_refused(self):
        # Call the unmocked implementation to verify endpoint rejection.
        with mock.patch.object(p, 'capture', return_value='tcp://remote:2376'):
            # setUp installs an engine mock; the pure capture policy is exercised
            # by restoring the imported function from a separate reference.
            with mock.patch.dict(os.environ, {'DOCKER_HOST': 'tcp://remote:2376', 'DOCKER_CONTEXT': ''}):
                with self.assertRaisesRegex(b.BootstrapError, 'локальный Docker'):
                    ENGINE_IMPL(b, self.checkout)

    def test_container_change_during_copy_does_not_switch_control(self):
        actual = p.populate_migration
        def change(*args):
            actual(*args)
            self.containers['gateway']['Id'] = 'different-gateway'
        with mock.patch.object(p, 'populate_migration', side_effect=change):
            with self.assertRaisesRegex(b.BootstrapError, 'pending'):
                self.adopt()
        self.assertEqual(self.control_calls, [])
        self.assertEqual(self.owner, self.legacy)
        self.assertEqual(p.marker(b, self.root)['phase'], 'pending')

    def test_delete_legacy_source_model_then_delegate_to_runtime(self):
        self.adopt()
        shutil.rmtree(self.legacy.parent.parent.parent)
        self.assertFalse(self.legacy.exists())
        self.assertTrue((self.root / ACTIVE / b.COMPOSE_RELATIVE_PATH).exists())
        args = b.build_parser().parse_args(['stop', '--dry-run'])
        with mock.patch.object(p.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0)) as run:
            self.assertEqual(p.dispatch(b, args, self.checkout, ['stop', '--dry-run']), 0)
            self.assertEqual(run.call_args.args[0], [sys.executable, '-B', str(self.root / 'bootstrap.py'), 'stop', '--dry-run'])
        # Runtime actually generates a Compose plan pointing to copied release,
        # not to the deleted UTS root. No Docker command is executed.
        with mock.patch.object(b, 'docker_executable', return_value='docker'), contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(p.dispatch(b, args, self.root, ['stop', '--dry-run']), 0)
        self.assertIn(str(self.root / ACTIVE / b.COMPOSE_RELATIVE_PATH), out.getvalue())
        self.assertNotIn(str(self.legacy), out.getvalue())

    def test_runtime_default_start_does_not_rebuild_from_checkout(self):
        self.adopt()
        args = b.build_parser().parse_args(['start', '--dry-run'])
        with mock.patch.object(args, 'func', return_value=0) as execute:
            p.dispatch(b, args, self.root, ['start', '--dry-run'])
        self.assertTrue(args.no_build)
        self.assertEqual(execute.call_args.args[1], self.root)

    def test_changed_engine_blocks_destructive_operation(self):
        self.adopt()
        args = b.build_parser().parse_args(['reset', '--yes'])
        with mock.patch.object(p, 'engine', return_value='engine-B'), mock.patch.object(args, 'func') as execute:
            with self.assertRaisesRegex(b.BootstrapError, 'daemon изменился'):
                p.dispatch(b, args, self.root, ['reset', '--yes'])
            execute.assert_not_called()

    def test_foreign_root_not_overwritten(self):
        self.root.mkdir(parents=True, mode=0o700)
        (self.root / 'sentinel').write_text('unrelated')
        with self.assertRaisesRegex(b.BootstrapError, 'не распознан'):
            self.adopt()
        self.assertEqual((self.root / 'sentinel').read_text(), 'unrelated')

    def test_fresh_start_provisions_runtime_only_when_no_stack_or_volumes(self):
        args = b.build_parser().parse_args(['start', '--no-open'])
        with mock.patch.object(p, 'inventory', return_value=[]), mock.patch.object(p, 'capture', return_value=''), mock.patch.object(b, 'source_revision', return_value=None), mock.patch.object(args, 'func', return_value=0) as execute:
            self.assertEqual(p.dispatch(b, args, self.checkout, ['start', '--no-open']), 0)
        self.assertEqual(p.marker(b, self.root)['phase'], 'ready')
        self.assertEqual(execute.call_args.args[1], self.root)
        self.assertFalse((self.checkout / b.STATE_RELATIVE_PATH).exists())
        self.assertTrue((self.root / 'bootstrap.py').exists())

    def test_fresh_start_refuses_residual_volumes(self):
        args = b.build_parser().parse_args(['start', '--no-open'])
        with mock.patch.object(p, 'inventory', return_value=[]), mock.patch.object(p, 'capture', return_value=DATA), mock.patch.object(args, 'func') as execute:
            with self.assertRaisesRegex(b.BootstrapError, 'остатки'):
                p.dispatch(b, args, self.checkout, ['start', '--no-open'])
        execute.assert_not_called()
        self.assertFalse(self.root.exists())

    def test_runtime_lock_conflict_blocks_operation(self):
        self.adopt()
        args = b.build_parser().parse_args(['stop'])
        with p.operation_lock(b, self.root), mock.patch.object(args, 'func') as execute:
            with self.assertRaisesRegex(b.BootstrapError, 'Runtime занят'):
                p.dispatch(b, args, self.root, ['stop'])
        execute.assert_not_called()

    def test_update_to_old_release_keeps_management(self):
        self.adopt()
        older = self.tmp / 'older-release'
        source(older)
        (older / 'tools/persistent_runtime.py').unlink()
        before = (self.root / 'tools/container_bootstrap.py').read_bytes()
        warning = b.install_launcher_update(self.root, older, 'test-update')
        self.assertIn('L-R2', warning)
        self.assertEqual((self.root / 'tools/container_bootstrap.py').read_bytes(), before)


if __name__ == '__main__':
    unittest.main()
