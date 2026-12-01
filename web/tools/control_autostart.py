#!/usr/bin/env python3
"""L-R3: systemd user supervision of the existing persistent web control plane.

Explicit installation, no Docker mutations, no checkout dependency at boot.
Compatible with an already adopted L-R2 runtime: install only this helper.
"""
from __future__ import annotations

import argparse
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import container_bootstrap as b
import persistent_runtime as p

HELPER = Path('tools/control_autostart.py')
CONFIG = Path('.dev-bootstrap/control-autostart.json')
UNIT = 'p2pkanban-web-control.service'
SCHEMA = 'p2pkanban-control-autostart/1'
SYSTEM_PYTHON = Path('/usr/bin/python3')
INTERVAL = 10
SOURCE_ROOT = Path(__file__).resolve().parents[1]


def require_linux():
    if not sys.platform.startswith('linux') or os.getuid() == 0:
        raise b.BootstrapError('L-R3 требует Linux/systemd и обычного владельца runtime (не root).')


def unit_path():
    base = Path(os.environ.get('XDG_CONFIG_HOME') or Path.home() / '.config')
    if not base.is_absolute():
        raise b.BootstrapError('XDG_CONFIG_HOME должен быть абсолютным.')
    return base / 'systemd/user' / UNIT


def exec_arg(value):
    value = str(value)
    if any(ord(c) < 32 or ord(c) == 127 for c in value):
        raise b.BootstrapError('Control service path содержит управляющие символы.')
    # systemd expands specifiers and dollar variables even in quoted ExecStart.
    return '"' + value.replace('\\', '\\\\').replace('"', '\\"').replace('%', '%%').replace('$', '$$') + '"'


def unit_text(root):
    return (f'# Managed by {SCHEMA}\n[Unit]\n'
            'Description=p2pKanban persistent web control supervisor\n'
            '[Service]\nType=simple\n'
            f'ExecStart={SYSTEM_PYTHON} -B {exec_arg(root / HELPER)} supervise\n'
            'Restart=always\nRestartSec=10s\nTimeoutStopSec=30s\n'
            'KillMode=control-group\nUMask=0077\n'
            '[Install]\nWantedBy=default.target\n')


def system_command(*args, check=True):
    result = subprocess.run(list(args), text=True, capture_output=True, timeout=30, check=False)
    if check and result.returncode:
        raise b.BootstrapError(f'{args[0]}: {result.stderr.strip() or result.stdout.strip() or result.returncode}')
    return result


def systemctl(*args, check=True):
    return system_command('systemctl', '--user', *args, check=check)


def linger():
    result = system_command('loginctl', 'show-user', str(os.getuid()), '--property=Linger', '--value', check=False)
    return {'yes': True, 'no': False}.get(result.stdout.strip()) if result.returncode == 0 else None


def local_endpoint(root):
    endpoint = os.environ.get('DOCKER_HOST') if not os.environ.get('DOCKER_CONTEXT') else None
    endpoint = endpoint or p.capture(b, root, 'context', 'inspect', '--format', '{{.Endpoints.docker.Host}}')
    if not endpoint.startswith('unix:///') or any(c.isspace() for c in endpoint):
        raise b.BootstrapError('L-R3 поддерживает только локальный абсолютный Unix Docker socket.')
    return endpoint


def write_atomic(path, data, mode=0o600):
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix='.' + path.name + '-', delete=False) as out:
        temp = Path(out.name)
        try:
            out.write(data)
            out.flush()
            os.fchmod(out.fileno(), mode)
            os.fsync(out.fileno())
            os.replace(temp, path)
        finally:
            temp.unlink(missing_ok=True)


def configuration(root, value):
    config = b.read_json_object(root / CONFIG)
    if (config.get('schema') != SCHEMA or config.get('root') != str(root)
            or config.get('engineId') != value['engineId']
            or not isinstance(config.get('dockerHost'), str)
            or not config['dockerHost'].startswith('unix:///')
            or any(c.isspace() for c in config['dockerHost'])):
        raise b.BootstrapError('Конфигурация L-R3 не подтверждена; повторите enable из доверенного checkout.')
    return config


def install(root, value, *, dry_run=False):
    if value.get('phase') != 'ready':
        raise b.BootstrapError('Сначала завершите L-R2: runtime должен быть ready.')
    if not SYSTEM_PYTHON.is_file() or not os.access(SYSTEM_PYTHON, os.X_OK):
        raise b.BootstrapError('Нет системного /usr/bin/python3.')
    if not shutil.which('systemctl') or not shutil.which('loginctl'):
        raise b.BootstrapError('systemd user manager/loginctl недоступны.')
    p.check_engine(b, root, value)
    config = {'schema': SCHEMA, 'root': str(root), 'engineId': value['engineId'], 'dockerHost': local_endpoint(root)}
    path = unit_path()
    unit = unit_text(root).encode('utf-8')
    helper = (SOURCE_ROOT / HELPER).read_bytes()
    # Never overwrite unrelated unit, symlinks, or live supervisor code/config.
    def preflight():
        if path.is_symlink() or (path.exists() and path.read_bytes() != unit):
            raise b.BootstrapError('Unit с этим именем уже существует и отличается; не перезаписываю.')
        result = systemctl('show', UNIT, '--property=FragmentPath', '--value', check=False)
        fragment = result.stdout.strip()
        if result.returncode and not path.exists():
            # A missing unit may return nonzero; a disconnected manager must be rejected separately.
            systemctl('show-environment')
        if fragment and Path(fragment) != path:
            raise b.BootstrapError('systemd видит другой unit; не перезаписываю.')
        overrides = systemctl('show', UNIT, '--property=DropInPaths', '--value', check=False)
        if overrides.stdout.strip():
            raise b.BootstrapError('Найдены systemd drop-ins; требуется ручная проверка.')
        active = systemctl('is-active', UNIT, check=False).stdout.strip() in {'active', 'activating', 'reloading'}
        for target in (root / HELPER, root / CONFIG):
            if target.is_symlink():
                raise b.BootstrapError('L-R3 не перезаписывает symlink.')
        if active and (not (root / HELPER).is_file() or (root / HELPER).read_bytes() != helper
                       or b.read_json_object(root / CONFIG) != config):
            raise b.BootstrapError('Supervisor активен с другой конфигурацией/версией. Сначала безопасно остановите unit вне обновления.')
    preflight()
    enabled_linger = linger()
    if dry_run:
        print(json.dumps({'runtime': str(root), 'unit': str(path), 'linger': enabled_linger,
                          'bootReady': enabled_linger is True, 'dryRun': True}, ensure_ascii=False))
        return 0
    if enabled_linger is not True:
        raise b.BootstrapError('Для запуска до входа в систему выполните loginctl enable-linger для своего пользователя и повторите enable.')
    with p.operation_lock(b, root):
        # Revalidate under the same runtime lock as start/stop/update.
        if p.marker(b, root) != value:
            raise b.BootstrapError('Runtime изменился во время установки.')
        p.check_engine(b, root, value)
        preflight()
        write_atomic(root / HELPER, helper, 0o700)
        write_atomic(root / CONFIG, (json.dumps(config, indent=2) + '\n').encode())
        if not path.exists():
            write_atomic(path, unit, 0o644)
    # No host service changes inside devctl tests; invoked explicitly by owner.
    systemctl('daemon-reload')
    if systemctl('show', UNIT, '--property=FragmentPath', '--value').stdout.strip() != str(path):
        raise b.BootstrapError('После daemon-reload systemd не загрузил ожидаемый unit; не включаю.')
    if systemctl('show', UNIT, '--property=DropInPaths', '--value').stdout.strip():
        raise b.BootstrapError('Найдены systemd drop-ins; не включаю.')
    systemctl('enable', '--now', UNIT)
    print('Control supervisor включён; проверяйте status и journalctl --user -u ' + UNIT)
    return 0


def deployment_ready(root, state):
    """Only live inventory, never old Compose working_dir/config_files labels."""
    tag = state.get('imageTag')
    port = state.get('webPort')
    bind = state.get('bindAddress')
    active = b.active_source_root(root, state)
    if (state.get('activeSourceRoot') and b.resolve_state_path(root, state['activeSourceRoot']) != active
            or not (active / b.COMPOSE_RELATIVE_PATH).is_file()
            or not isinstance(tag, str) or not tag or type(port) is not int or not 1 <= port <= 65535
            or bind not in {'127.0.0.1', '0.0.0.0'}):
        raise b.BootstrapError('Состояние deployment не подтверждено.')
    ids = p.inventory(b, root)
    if len(ids) != len(p.SERVICES) or len(set(ids)) != len(ids):
        raise b.BootstrapError('Набор контейнеров не готов/неоднозначен.')
    items = json.loads(p.capture(b, root, 'inspect', *ids))
    if (not isinstance(items, list) or len(items) != len(ids)
            or any(not isinstance(item, dict) for item in items)
            or {item.get('Id') for item in items} != set(ids)):
        raise b.BootstrapError('Docker inspect вернул неоднозначный набор.')
    expected = {'backend': 'p2pkanban/backend:' + tag, 'web': 'p2pkanban/web:' + tag,
                'postgres': 'postgres:16-alpine', 'gateway': 'p2pkanban/gateway:local', 'bootstrap-init': 'alpine:3.20'}
    seen = set()
    for item in items:
        labels = b.container_labels(item)
        service = labels.get('com.docker.compose.service')
        if (service not in expected or service in seen or labels.get('com.docker.compose.project') != b.COMPOSE_PROJECT
                or item.get('Id') not in ids or b.container_image(item) != expected[service]):
            raise b.BootstrapError('Identity Compose deployment не подтверждена.')
        seen.add(service)
        p.exact_mounts(b, service, item)
        st = item.get('State') or {}
        healthy = (st.get('Status') == 'exited' and st.get('ExitCode') == 0) if service == 'bootstrap-init' else (
            st.get('Running') is True and st.get('Health', {}).get('Status') == 'healthy')
        if not healthy:
            raise b.BootstrapError(f'Docker service {service} ещё не готов.')
        if service == 'gateway':
            bindings = (item.get('NetworkSettings') or {}).get('Ports', {}).get('8080/tcp') or []
            if (len(bindings) != 1 or bindings[0].get('HostIp') != bind
                    or b.gateway_binding(item) != (port, bind)):
                raise b.BootstrapError('Gateway port/bind не совпадает с runtime state.')
    if not b.http_ready(f'http://127.0.0.1:{port}/healthz'):
        raise b.BootstrapError('Gateway healthz ещё не готов.')


def recovery_step(root, child=None):
    """One reconciliation; never kills listeners, never starts/recreates Docker."""
    value = p.marker(b, root)
    if not value or value['phase'] != 'ready':
        return 'runtime absent/pending', child
    config = configuration(root, value)
    state = b.load_state(root)
    if state.get('status') != 'running':
        return 'deployment not running by intent', child
    if b.update_control_health(root).get('controlVersion'):
        return 'control ready', child
    if child is not None and child.poll() is None:
        return 'control child starting', child
    if not b.is_port_available(b.DEFAULT_UPDATE_CONTROL_PORT):
        return 'control port occupied; no eviction', None
    with p.operation_lock(b, root):
        value = p.marker(b, root)
        if not value or value['phase'] != 'ready' or configuration(root, value) != config:
            return 'runtime changed', None
        state = b.load_state(root)
        if state.get('status') != 'running':
            return 'deployment not running by intent', None
        if b.update_control_health(root).get('controlVersion'):
            return 'control ready', None
        if not b.is_port_available(b.DEFAULT_UPDATE_CONTROL_PORT):
            return 'control port occupied; no eviction', None
        p.check_engine(b, root, value)
        deployment_ready(root, state)
        # A fresh Python child loads the current installed control code, even after update.
        child = subprocess.Popen([sys.executable, '-B', str(root / HELPER), 'serve'],
                                 cwd=root, stdin=subprocess.DEVNULL)
        # Hold operation lock until the child binds and initializes or exits.
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            if child.poll() is not None:
                return 'control child exited; retry', None
            if b.update_control_health(root).get('controlVersion'):
                return 'control ready', child
            time.sleep(0.2)
        return 'control child starting; retry health', child


def service_environment(root):
    # systemd user manager has a different environment from the installing shell.
    os.environ['XDG_DATA_HOME'] = str(root.parents[1])
    value = p.marker(b, root)
    if not value or value.get('phase') != 'ready':
        raise b.BootstrapError('Нет ready runtime.')
    config = configuration(root, value)
    for key in ('DOCKER_CONTEXT', 'DOCKER_TLS_VERIFY', 'DOCKER_TLS', 'DOCKER_CERT_PATH'):
        os.environ.pop(key, None)
    os.environ['DOCKER_HOST'] = config['dockerHost']
    # Never proxy loopback readiness or updater requests.
    for key in ('NO_PROXY', 'no_proxy'):
        os.environ[key] = ','.join(filter(None, (os.environ.get(key), '127.0.0.1', 'localhost')))


def supervise(root):
    # Normal systemd shutdown must unwind operation_lock, not leave a stale O_EXCL file.
    def terminate(_signal, _frame):
        raise SystemExit(0)
    signal.signal(signal.SIGTERM, terminate)
    service_environment(root)
    child = None
    previous = None
    while True:
        if child is not None and child.poll() is not None:
            child = None
        try:
            result, child = recovery_step(root, child)
        except (b.BootstrapError, OSError, ValueError, TypeError, AttributeError, subprocess.TimeoutExpired) as exc:
            result = 'blocked: ' + str(exc)
        if result != previous:
            print(result, flush=True)
            previous = result
        time.sleep(INTERVAL)


def serve(root):
    # Bind before constructing ControlApplication (which writes private state).
    # This avoids modifying that state if another process won the port race.
    import update_control_plane as control
    with control.ThreadingHTTPServer(('127.0.0.1', b.DEFAULT_UPDATE_CONTROL_PORT), control.ControlHandler) as server:
        application = control.ControlApplication(root, b.DEFAULT_UPDATE_CONTROL_PORT)
        server.application = application
        application.server = server
        server.serve_forever(poll_interval=0.5)
    return 0


def status(root, value, *, require_ready=False):
    result = systemctl('show', UNIT, '--property=LoadState,UnitFileState,ActiveState,SubState,FragmentPath', check=False)
    unit = dict(line.split('=', 1) for line in result.stdout.splitlines() if '=' in line) if result.returncode == 0 else {}
    boot_linger = linger()
    health = b.update_control_health(root) if value else {}
    control_ready = bool(health.get('controlVersion'))
    control_current = control_ready and health.get('scriptSha256') == b.file_sha256(root / b.UPDATE_CONTROL_RELATIVE_PATH)
    config = False
    if value:
        try:
            configuration(root, value)
            config = (root / HELPER).is_file()
        except b.BootstrapError:
            pass
    unit_matches = unit.get('FragmentPath') == str(unit_path()) and unit_path().is_file() and unit_path().read_bytes() == unit_text(root).encode()
    boot_enabled = bool(config and unit_matches and boot_linger is True and unit.get('UnitFileState') == 'enabled')
    state = b.load_state(root) if value else {}
    verified = None
    blocker = None
    if require_ready:
        verified = False
        if not (boot_enabled and unit.get('ActiveState') == 'active' and value.get('phase') == 'ready'
                and state.get('status') == 'running' and control_current):
            blocker = 'Не подтверждены bootEnabled, active unit, ready/running runtime и актуальный control plane.'
        else:
            try:
                service_environment(root)
                p.check_engine(b, root, value)
                deployment_ready(root, state)
                verified = True
            except (b.BootstrapError, OSError, ValueError, TypeError, AttributeError, subprocess.TimeoutExpired) as exc:
                blocker = str(exc)
    print(json.dumps({'schema': SCHEMA, 'root': str(root), 'phase': value.get('phase', 'absent'),
                      'configured': config, 'unitMatches': unit_matches, 'unit': unit, 'linger': boot_linger,
                      'bootEnabled': boot_enabled, 'controlReady': control_ready, 'controlCurrent': control_current,
                      'deploymentStatus': state.get('status'), 'verifiedReady': verified, 'blocker': blocker}, ensure_ascii=False))
    return 1 if require_ready and not verified else 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    sub.add_parser('enable').add_argument('--dry-run', action='store_true')
    sub.add_parser('status').add_argument('--require-ready', action='store_true')
    sub.add_parser('supervise', help=argparse.SUPPRESS)
    sub.add_parser('serve', help=argparse.SUPPRESS)
    args = parser.parse_args(argv)
    try:
        require_linux()
        if args.command in {'supervise', 'serve'}:
            os.environ['XDG_DATA_HOME'] = str(SOURCE_ROOT.parents[1])
            root = p.checked_root(b, SOURCE_ROOT)
            if root != SOURCE_ROOT:
                raise b.BootstrapError('Service must run only from installed runtime.')
            if args.command == 'supervise':
                return supervise(root)
            service_environment(root)
            return serve(root)
        root = p.checked_root(b, SOURCE_ROOT)
        value = p.marker(b, root)
        return install(root, value, dry_run=args.dry_run) if args.command == 'enable' else status(root, value, require_ready=args.require_ready)
    except (b.BootstrapError, OSError, ValueError, subprocess.TimeoutExpired) as exc:
        print(f'L-R3: {exc}', file=sys.stderr)
        return 1
    except KeyboardInterrupt:
        return 130


if __name__ == '__main__':
    raise SystemExit(main())
