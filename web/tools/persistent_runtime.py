"""L-R2: one user-owned deployment root, separate from source and Docker data.

No container mutation in adoption. Existing Docker labels remain historical;
all subsequent Compose commands explicitly use the copied active source.
"""
from __future__ import annotations

import copy
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from contextlib import contextmanager
from pathlib import Path

MARKER = Path('.dev-bootstrap/persistent-runtime.json')
SCHEMA = 'p2pkanban-persistent-runtime/1'
MANAGEMENT = ('bootstrap.py', 'tools/container_bootstrap.py',
              'tools/resilient_bootstrap.py', 'tools/update_control_plane.py',
              'tools/persistent_runtime.py')
SERVICES = {'bootstrap-init', 'postgres', 'backend', 'web', 'gateway'}
ARTIFACTS = ('releases', 'backups', 'update-reports', 'launcher-backups',
             'container-runs', 'offline-images.json')
MUTATIONS = {'start', 'stop', 'reset', 'update', 'rollback', 'watch-updates', 'bundle-import'}
RELAY_ENV = {'TRANSPORTS__NOSTR__RELAYS': 'P2PKANBAN_NOSTR_RELAYS',
             'TRANSPORTS__NOSTR__MIN_RELAY_ACKS': 'P2PKANBAN_NOSTR_MIN_RELAY_ACKS'}


def runtime_root() -> Path:
    if os.name == 'nt':
        base = Path(os.environ.get('LOCALAPPDATA') or Path.home() / 'AppData/Local')
    else:
        base = Path(os.environ.get('XDG_DATA_HOME') or Path.home() / '.local/share')
    if not base.is_absolute():
        raise ValueError('XDG_DATA_HOME/LOCALAPPDATA должен быть абсолютным путём.')
    return base.resolve() / 'p2pkanban' / 'web'


def checked_root(b, checkout: Path) -> Path:
    root = runtime_root()
    if root.is_symlink() or root.parent.is_symlink():
        raise b.BootstrapError('Runtime root / его родитель не должен быть symlink.')
    if root != checkout and (root in checkout.parents or checkout in root.parents):
        raise b.BootstrapError('Runtime и checkout не должны быть вложены друг в друга.')
    if root != checkout and any((p / '.git').exists() or (p / '.devctl/workspace.json').exists()
                                or p.name == 'UserTestSpace' for p in (root, *root.parents)):
        raise b.BootstrapError('Runtime root не должен лежать в checkout/workspace/UserTestSpace.')
    if os.name != 'nt' and root.parent.exists() and (root.parent.stat().st_uid != os.getuid() or root.parent.stat().st_mode & 0o022):
        raise b.BootstrapError('Родитель runtime должен принадлежать пользователю и не быть доступен на запись другим.')
    if os.name != 'nt' and root.exists() and (root.stat().st_uid != os.getuid() or root.stat().st_mode & 0o077):
        raise b.BootstrapError('Runtime root должен принадлежать пользователю и иметь права 0700.')
    return root


def marker(b, root: Path) -> dict:
    if not root.exists():
        return {}
    value = b.read_json_object(root / MARKER)
    if (value.get('schema') != SCHEMA or value.get('root') != str(root)
            or value.get('composeProject') != b.COMPOSE_PROJECT
            or value.get('phase') not in {'ready', 'pending'}
            or not isinstance(value.get('engineId'), str) or not value['engineId']
            or b.find_project_root(root) != root
            or not all((root / p).is_file() for p in MANAGEMENT)):
        raise b.BootstrapError(f'Постоянный runtime повреждён/не распознан: {root}. Не перезаписываю.')
    return value


def capture(b, cwd: Path, *argv: str) -> str:
    result = b.run_capture([b.docker_executable(), *argv], cwd=cwd,
                           env=os.environ.copy(), timeout=30)
    if result.returncode:
        raise b.BootstrapError('Docker не подтвердил операцию чтения: ' + ' '.join(argv[:2]))
    return result.stdout.strip()


def engine(b, cwd: Path) -> str:
    # DOCKER_CONTEXT overrides DOCKER_HOST. Never adopt a remote endpoint.
    endpoint = (os.environ.get('DOCKER_HOST') if not os.environ.get('DOCKER_CONTEXT') else None)
    endpoint = endpoint or capture(b, cwd, 'context', 'inspect', '--format', '{{.Endpoints.docker.Host}}')
    if not endpoint.startswith(('unix://', 'npipe://')):
        raise b.BootstrapError('L-R2 поддерживает только локальный Docker socket/npipe.')
    identity = capture(b, cwd, 'info', '--format', '{{.ID}}')
    if not identity or identity == '<no value>' or any(c.isspace() for c in identity):
        raise b.BootstrapError('Docker daemon ID не подтверждён.')
    return identity


def check_engine(b, cwd: Path, value: dict) -> None:
    if engine(b, cwd) != value['engineId']:
        raise b.BootstrapError('Docker daemon изменился. Runtime не управляет чужим Docker.')


def inventory(b, cwd: Path) -> list[str]:
    raw = capture(b, cwd, 'ps', '--all', '--no-trunc', '--filter',
                  f'label=com.docker.compose.project={b.COMPOSE_PROJECT}', '--format', '{{.ID}}')
    return raw.splitlines() if raw else []


def require_empty(b, cwd: Path) -> None:
    ids = inventory(b, cwd)
    names = capture(b, cwd, 'volume', 'ls', '--format', '{{.Name}}').splitlines()
    expected = {b.COMPOSE_PROJECT + suffix for suffix in ('_postgres_data', '_bootstrap_secrets')}
    if ids or expected.intersection(names) or b.load_state(cwd):
        raise b.BootstrapError('Найден существующий deployment или его остатки. '
                               'Сначала adopt-running --dry-run; автоматической переустановки не будет.')


@contextmanager
def operation_lock(b, root: Path):
    root.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    path = root.parent / '.web-operation.lock'
    try:
        fd = os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
    except FileExistsError as exc:
        raise b.BootstrapError(f'Runtime занят или оставил lock: {path}. '
                               'Проверьте PID и отсутствие процесса перед ручным удалением.') from exc
    try:
        with os.fdopen(fd, 'w') as stream:
            stream.write(str(os.getpid()) + '\n')
        yield
    finally:
        path.unlink(missing_ok=True)


def no_symlinks(b, path: Path) -> None:
    if path.is_symlink() or any(p.is_symlink() for p in path.rglob('*')):
        raise b.BootstrapError(f'Копирование symlink из runtime-источника запрещено: {path}')


def copy_source(b, source: Path, target: Path) -> None:
    # Reject symlinks in files actually copied, but ignore normal build/dependency dirs.
    ignored = {'.git', '.dev-bootstrap', '__pycache__', 'node_modules', 'target',
               'dist', 'playwright-report', 'test-results'}
    for directory, dirs, files in os.walk(source, followlinks=False):
        dirs[:] = [n for n in dirs if n not in ignored and not n.startswith('.env')]
        for name in dirs + [n for n in files if n not in ignored and (not n.startswith('.env') or n == '.env.example')]:
            if (Path(directory) / name).is_symlink():
                raise b.BootstrapError('Runtime source содержит symlink вне исключённых каталогов.')
    b.copy_source_tree(source, target)
    b.validate_update_source(target)
    if b.source_fingerprint(source) != b.source_fingerprint(target):
        raise b.BootstrapError('Контрольный fingerprint копии исходников не совпадает.')


def new_marker(b, root: Path, identity: str, phase: str, **fields) -> dict:
    return {'schema': SCHEMA, 'root': str(root), 'composeProject': b.COMPOSE_PROJECT,
            'engineId': identity, 'phase': phase, 'createdAt': b.iso_now(), **fields}


def publish(b, root: Path, populate) -> None:
    # Staging and final root share a filesystem. Never overwrite an existing root.
    with tempfile.TemporaryDirectory(prefix='.web-incoming-', dir=root.parent) as tmp:
        stage = Path(tmp) / 'web'
        populate(stage)
        stage.chmod(0o700)
        if root.exists() or root.is_symlink():
            raise b.BootstrapError('Runtime появился параллельно; не перезаписываю.')
        os.rename(stage, root)


def provision_fresh(b, checkout: Path, root: Path, identity: str, offline: bool) -> None:
    require_empty(b, checkout)
    def populate(stage):
        copy_source(b, checkout, stage)
        revision = b.source_revision(checkout)
        if revision:
            info = b.read_json_object(stage / b.BUILD_INFO_FILENAME)
            info['gitCommit'] = revision
            b.write_json_object(stage / b.BUILD_INFO_FILENAME, info)
        b.write_build_patch(stage, b.source_patch(checkout))
        if offline:
            manifest = checkout / '.dev-bootstrap/offline-images.json'
            if not manifest.is_file() or manifest.is_symlink():
                raise b.BootstrapError('Сначала bundle-import для этих исходников.')
            (stage / '.dev-bootstrap').mkdir()
            shutil.copy2(manifest, stage / '.dev-bootstrap/offline-images.json')
            # Recheck IDs before publication; no Docker load/pull here.
            b.resilient.offline_environment(b, stage, {})
        b.write_json_object(stage / MARKER, new_marker(b, root, identity, 'ready'), private=True)
    publish(b, root, populate)


def exact_mounts(b, service: str, container: dict) -> None:
    data = b.COMPOSE_PROJECT + '_postgres_data'
    secrets = b.COMPOSE_PROJECT + '_bootstrap_secrets'
    expected = {'postgres': {'/var/lib/postgresql/data': data, '/run/p2pkanban-secrets': secrets},
                'backend': {'/run/p2pkanban-secrets': secrets},
                'bootstrap-init': {'/run/p2pkanban-secrets': secrets}}.get(service, {})
    mounts = container.get('Mounts') or []
    if (len(mounts) != len(expected) or any(m.get('Type') != 'volume' for m in mounts)
            or {m.get('Destination'): m.get('Name') for m in mounts} != expected):
        raise b.BootstrapError(f'Неожиданные mounts в {service}; перенос отменён.')


def compose_path(b, container: dict) -> Path:
    raw = b.container_labels(container).get('com.docker.compose.project.config_files', '')
    path = Path(raw)
    if not path.is_absolute() or ',' in raw or not path.is_file() or path.parts[-3:] != ('deploy', 'bootstrap', 'compose.yaml'):
        raise b.BootstrapError('Активный Compose source отсутствует или нестандартен.')
    return path.resolve()


def read_relay_env(b, backend: dict) -> dict:
    raw = backend.get('Config', {}).get('Env', [])
    result = {}
    for item in raw:
        key, sep, value = item.partition('=')
        if sep and key in RELAY_ENV:
            result[RELAY_ENV[key]] = value
    # The only variable runtime configuration outside port, tag and build info in the stock Compose.
    if set(result) != set(RELAY_ENV.values()):
        raise b.BootstrapError('Не подтверждены настройки Nostr существующего backend.')
    return result


def discover(b, cwd: Path) -> dict:
    containers = {s: b.compose_service_container(cwd, s, include_stopped=True) for s in sorted(SERVICES)}
    identities = {}
    for service, container in containers.items():
        labels = b.container_labels(container)
        if labels.get('com.docker.compose.project') != b.COMPOSE_PROJECT or labels.get('com.docker.compose.service') != service:
            raise b.BootstrapError('Compose labels не совпали с ожидаемыми.')
        exact_mounts(b, service, container)
        state = container.get('State') or {}
        if service == 'bootstrap-init':
            healthy = state.get('Status') == 'exited' and state.get('ExitCode') == 0
        else:
            healthy = state.get('Running') is True and state.get('Health', {}).get('Status') == 'healthy'
        cid, image = container.get('Id'), container.get('Image')
        if not healthy or not isinstance(cid, str) or not cid or not isinstance(image, str) or not image:
            raise b.BootstrapError(f'Сервис {service} не готов или его identity не подтверждён.')
        identities[service] = {'containerId': cid, 'imageId': image}
    if set(inventory(b, cwd)) != {item['containerId'] for item in identities.values()}:
        raise b.BootstrapError('Набор Compose containers неоднозначен.')
    backend, web, gateway = (containers[x] for x in ('backend', 'web', 'gateway'))
    tag = b.image_tag(b.container_image(backend), 'p2pkanban/backend')
    if (tag != b.image_tag(b.container_image(web), 'p2pkanban/web')
            or b.container_image(gateway) != 'p2pkanban/gateway:local'
            or b.container_image(containers['postgres']) != 'postgres:16-alpine'
            or b.container_image(containers['bootstrap-init']) != 'alpine:3.20'):
        raise b.BootstrapError('Образы deployment отличаются от поддерживаемого Compose layout.')
    ports = gateway.get('NetworkSettings', {}).get('Ports', {}).get('8080/tcp') or []
    if len(ports) != 1 or ports[0].get('HostIp') not in {'127.0.0.1', '0.0.0.0'}:
        raise b.BootstrapError('Неоднозначный/nonstandard gateway bind.')
    port, bind = b.gateway_binding(gateway)
    if not b.http_ready(f'http://127.0.0.1:{port}/healthz'):
        raise b.BootstrapError('Gateway не прошёл healthz.')
    # Gateway may still have the labels of an older release. Only web/backend
    # identify the active source; both must agree.
    path = compose_path(b, backend)
    if compose_path(b, web) != path:
        raise b.BootstrapError('Web и backend указывают на разные active Compose sources.')
    active = path.parents[2]
    roots = b.compose_deployment_roots(backend)
    legacy = next((p.resolve() for p in roots if (p / b.STATE_RELATIVE_PATH).is_file()), None)
    if legacy is None:
        raise b.BootstrapError('Исходный state не найден; восстановление утраченного state — отдельная задача.')
    if (legacy / '.dev-bootstrap').is_symlink() or (legacy / b.STATE_RELATIVE_PATH).is_symlink():
        raise b.BootstrapError('Legacy state не должен быть symlink.')
    state = b.load_state(legacy)
    if re.fullmatch(r'rollback-[0-9]{8}-[0-9]{6}', tag):
        version, revision = state.get('appVersion'), None
    else:
        version, revision = b.image_version_and_revision(tag)
    if (not isinstance(version, str) or state.get('status') != 'running' or state.get('appVersion') != version
            or state.get('imageTag') != tag or state.get('webPort') != port or state.get('bindAddress') != bind
            or (state.get('activeSourceRoot') and b.resolve_state_path(legacy, state['activeSourceRoot']) is None)
            or b.active_source_root(legacy, state).resolve() != active or b.read_version(active) != version):
        raise b.BootstrapError('State / active source / живые контейнеры не согласованы.')
    rev = state.get('activeRevision')
    if rev is not None and (not isinstance(rev, str) or not re.fullmatch(r'[0-9a-f]{7,64}', rev)
                            or (revision is not None and not (rev.startswith(revision) or revision.startswith(rev)))):
        raise b.BootstrapError('Revision state не совпадает с image tag.')
    b.validate_update_source(active)
    return {'legacy': legacy, 'state': state, 'active': active, 'identity': identities,
            'relayEnv': read_relay_env(b, backend), 'port': port, 'tag': tag}


def idle_control(b, legacy: Path, root: Path) -> Path | None:
    health = b.any_update_control_health()
    owner = health.get('projectRoot')
    if not owner:
        if not b.is_port_available(b.DEFAULT_UPDATE_CONTROL_PORT):
            raise b.BootstrapError('Control port занят неизвестным процессом; не останавливаю.')
        return None
    path = Path(owner).resolve()
    if path not in {legacy, root}:
        raise b.BootstrapError('Control plane принадлежит другому runtime; не останавливаю.')
    if b.read_json_object(path / '.dev-bootstrap/update-job.json').get('status') in {'queued', 'running'}:
        raise b.BootstrapError('Control plane выполняет обновление; перенос запрещён.')
    return path


def state_digest(state: dict) -> str:
    return hashlib.sha256(json.dumps(state, sort_keys=True, ensure_ascii=False).encode()).hexdigest()


def state_paths(b, stage: Path, legacy: Path, state: dict, base_source: str) -> dict:
    result = copy.deepcopy(state)
    def source_path(raw):
        if raw is None:
            return base_source
        path = b.resolve_state_path(stage, raw)
        original = b.resolve_state_path(legacy, raw)
        if path is None or original is None or not (path / b.COMPOSE_RELATIVE_PATH).is_file() or not (original / b.COMPOSE_RELATIVE_PATH).is_file():
            raise b.BootstrapError('История содержит недоступный source path; перенос отменён.')
        if b.source_fingerprint(original) != b.source_fingerprint(path):
            raise b.BootstrapError('Fingerprint release source не совпал.')
        return raw
    def artifact(raw):
        if raw is None:
            return None
        if not isinstance(raw, str) or Path(raw).is_absolute():
            raise b.BootstrapError('Абсолютная/некорректная ссылка на backup/report.')
        target = (stage / raw).resolve()
        allowed = [(stage / '.dev-bootstrap' / n).resolve() for n in ('backups', 'update-reports')]
        original = legacy / raw
        if not any(p in target.parents for p in allowed) or not target.is_file() or not original.is_file():
            raise b.BootstrapError('История содержит недоступный backup/report; перенос отменён.')
        if b.file_sha256(original) != b.file_sha256(target):
            raise b.BootstrapError('Контрольная сумма backup/report не совпала.')
        return raw
    result['activeSourceRoot'] = source_path(result.get('activeSourceRoot'))
    history = result.get('releaseHistory', [])
    if not isinstance(history, list):
        raise b.BootstrapError('Некорректная releaseHistory.')
    for item in history:
        if not isinstance(item, dict):
            raise b.BootstrapError('Некорректная запись releaseHistory.')
        if not item.get('sourceRoot'):
            raise b.BootstrapError('История не содержит sourceRoot обновления.')
        for field in ('previousSourceRoot', 'sourceRoot'):
            item[field] = source_path(item.get(field))
        if 'backup' in item:
            artifact(item['backup'])
    if 'lastUpdateReport' in result:
        artifact(result['lastUpdateReport'])
    return result


def populate_migration(b, checkout: Path, root: Path, stage: Path, identity: str, found: dict) -> None:
    legacy = found['legacy']
    copy_source(b, legacy, stage)
    for item in ARTIFACTS:
        source = legacy / '.dev-bootstrap' / item
        if not source.exists() and not source.is_symlink():
            continue
        no_symlinks(b, source)
        dest = stage / '.dev-bootstrap' / item
        dest.parent.mkdir(parents=True, exist_ok=True)
        if source.is_dir():
            shutil.copytree(source, dest)
        else:
            shutil.copy2(source, dest)
    # Original base source must survive even when management scripts are newer.
    base = b.UPDATE_RELEASES_RELATIVE_PATH / 'lr2-legacy-base' / 'source'
    if (stage / base).exists():
        raise b.BootstrapError('Legacy release name collision.')
    (stage / base).parent.mkdir(parents=True, exist_ok=True)
    copy_source(b, legacy, stage / base)
    state = state_paths(b, stage, legacy, found['state'], base.as_posix())
    state['adoptedAt'] = b.iso_now()
    state['persistentRuntime'] = SCHEMA
    state['relayEnvironment'] = found['relayEnv']
    for file in MANAGEMENT:
        if not (checkout / file).is_file():
            raise b.BootstrapError('L-R2 management source неполон.')
        shutil.copy2(checkout / file, stage / file)
    # L-R3 is optional for existing L-R2 markers; carry the helper into new adoptions.
    helper = Path("tools/control_autostart.py")
    if (checkout / helper).is_file():
        shutil.copy2(checkout / helper, stage / helper)
    b.write_state(stage, state)
    b.write_json_object(stage / MARKER, new_marker(b, root, identity, 'pending',
        legacyRoot=str(legacy), legacyStateSha256=state_digest(found['state']), containers=found['identity'],
        copiedStateSha256=state_digest(state), managementSha256={name: b.file_sha256(stage / name) for name in MANAGEMENT}), private=True)


def validate_pending(b, root: Path, found: dict, value: dict) -> None:
    legacy = found['legacy']
    base = b.UPDATE_RELEASES_RELATIVE_PATH / 'lr2-legacy-base' / 'source'
    if not (root / base / b.COMPOSE_RELATIVE_PATH).is_file() or b.source_fingerprint(legacy) != b.source_fingerprint(root / base):
        raise b.BootstrapError('Pending base source больше не совпадает с legacy.')
    # Verify both old and copied paths again; a retry must not bless damaged files.
    state_paths(b, root, legacy, found['state'], base.as_posix())
    if value.get('copiedStateSha256') != state_digest(b.load_state(root)) or value.get('managementSha256') != {name: b.file_sha256(root / name) for name in MANAGEMENT}:
        raise b.BootstrapError('Pending runtime state или management повреждены; не продолжаю.')


def adopt(b, args, checkout: Path) -> int:
    root = checked_root(b, checkout)
    if args.runtime_root and Path(args.runtime_root).expanduser().resolve() != root:
        raise b.BootstrapError(f'L-R2 использует единственный постоянный runtime: {root}')
    value = marker(b, root)
    identity = engine(b, checkout)
    if value and value['engineId'] != identity:
        raise b.BootstrapError('Runtime принадлежит другому Docker daemon.')
    if value.get('phase') == 'ready':
        if not b.load_state(root):
            raise b.BootstrapError('Постоянный runtime зарегистрирован, но не содержит state установки.')
        print(f'Runtime уже зарегистрирован: {root}. Контейнеры не изменены.')
        return 0
    found = discover(b, checkout)
    legacy = found['legacy']
    if legacy == root or legacy in root.parents or root in legacy.parents:
        raise b.BootstrapError('Legacy source и runtime пересекаются.')
    if value and (value.get('legacyRoot') != str(legacy) or value.get('legacyStateSha256') != state_digest(found['state'])
                  or value.get('containers') != found['identity']):
        raise b.BootstrapError('Pending migration больше не соответствует deployment. Не перезаписываю.')
    idle_control(b, legacy, root)
    if b.read_json_object(legacy / '.dev-bootstrap/update-job.json').get('status') in {'queued', 'running'}:
        raise b.BootstrapError('Legacy update-job ещё не завершён; перенос запрещён.')
    # Check referenced files before the read-only plan too.
    state_paths(b, legacy, legacy, found['state'], '.dev-bootstrap/releases/lr2-legacy-base/source')
    if (legacy / b.UPDATE_LOCK_RELATIVE_PATH).exists():
        raise b.BootstrapError('Legacy update.lock существует; сначала завершите обновление.')
    print(f'Legacy: {legacy}\nRuntime: {root}\nWeb: http://127.0.0.1:{found["port"]}\nImage: {found["tag"]}')
    print('Перенос только файлов управления; Docker containers, data/secrets volumes остаются на месте.')
    if args.dry_run:
        print('Dry-run: ничего не изменено.')
        return 0
    with operation_lock(b, root), b.update_lock(legacy):
        if marker(b, root) != value or discover(b, checkout) != found:
            raise b.BootstrapError('Deployment изменился после проверки.')
        owner = idle_control(b, legacy, root)
        if not value:
            publish(b, root, lambda stage: populate_migration(b, checkout, root, stage, identity, found))
            value = marker(b, root)
        validate_pending(b, root, found, value)
        # Publication is pending until control is healthy. A failed transfer
        # does not authorize destructive commands from either new checkout.
        try:
            if discover(b, checkout) != found or engine(b, checkout) != identity:
                raise b.BootstrapError('Deployment изменился во время копирования.')
            owner = idle_control(b, legacy, root)
            if owner == legacy:
                b.stop_any_p2p_update_control(expected_root=legacy)
            if owner != root and not b.is_port_available(b.DEFAULT_UPDATE_CONTROL_PORT):
                raise b.BootstrapError('Control port занят; не пытаюсь убивать процессы.')
            b.ensure_update_control_plane(root, strict=True)
            if not b.update_control_health(root).get('controlVersion'):
                raise b.BootstrapError('Новый control plane не подтвердил владельца.')
            if discover(b, checkout) != found or engine(b, checkout) != identity:
                raise b.BootstrapError('Deployment изменился во время передачи control plane.')
            value['phase'] = 'ready'
            value['committedAt'] = b.iso_now()
            b.write_json_object(root / MARKER, value, private=True)
        except Exception as exc:
            # Do not delete the copied backup or the legacy root. Retry from
            # an updated checkout after fixing the reported blocker.
            try:
                if b.any_update_control_health().get('projectRoot') == str(root):
                    b.stop_any_p2p_update_control(expected_root=root)
                if owner == legacy and b.is_port_available(b.DEFAULT_UPDATE_CONTROL_PORT):
                    b.ensure_update_control_plane(legacy, strict=True)
            except Exception:
                print('Не удалось вернуть прежний control plane; web containers не остановлены.', file=sys.stderr)
            raise b.BootstrapError(f'Перенос не завершён; runtime pending. Повторите adopt-running после проверки: {exc}') from exc
    print('Runtime ready; control plane перенесён, container/image IDs и health проверены повторно.')
    return 0


def status(b, checkout: Path) -> int:
    root = checked_root(b, checkout)
    value = marker(b, root)
    # Never emit private deployment state or control session token.
    daemon_matches = None
    if value:
        try:
            daemon_matches = engine(b, checkout) == value['engineId']
        except (b.BootstrapError, OSError, subprocess.TimeoutExpired):
            pass
    state = b.load_state(root) if value else {}
    payload = {'schema': SCHEMA, 'root': str(root), 'phase': value.get('phase', 'absent'),
               'legacyRoot': value.get('legacyRoot'), 'engineId': value.get('engineId'),
               'activeSourceRoot': state.get('activeSourceRoot'), 'webPort': state.get('webPort'),
               'imageTag': state.get('imageTag'), 'daemonMatches': daemon_matches, 'controlReady': bool(b.update_control_health(root).get('controlVersion')) if value else False}
    print(json.dumps(payload, ensure_ascii=False))
    return 0


def dispatch(b, args, checkout: Path, arguments: list[str]) -> int:
    if args.command == 'adopt-running':
        return adopt(b, args, checkout)
    if args.command == 'runtime-status':
        return status(b, checkout)
    if args.command == 'bundle-export':
        return args.func(args, checkout)
    root = checked_root(b, checkout)
    value = marker(b, root)
    dry = getattr(args, 'dry_run', False)
    if args.command == 'start' and args.source_dir and (args.no_build or args.offline):
        raise b.BootstrapError('--source-dir требует сборку; несовместим с --no-build/--offline.')
    if value:
        if value['phase'] != 'ready':
            raise b.BootstrapError('Runtime pending. Завершите adopt-running; обычные команды запрещены.')
        if checkout != root:
            # Runtime code, not the version in the invoking checkout, controls the node.
            # Preserve the caller cwd for relative --source-dir / bundle paths.
            return subprocess.run([sys.executable, '-B', str(root / 'bootstrap.py'), *arguments], check=False).returncode
        state = b.load_state(root)
        if args.command == 'start' and state.get('imageTag') and state.get('status') in {'running', 'stopped'} and not args.source_dir and not args.offline:
            # Starting the installed node is not an implicit rebuild/update.
            args.no_build = True
        if args.command in MUTATIONS and not dry:
            with operation_lock(b, root):
                check_engine(b, root, value)
                state = b.load_state(root)
                if not state:
                    require_empty(b, root)
                if state.get('activeSourceRoot') and (args.command == 'bundle-import' or (args.command == 'start' and args.offline)):
                    raise b.BootstrapError('Offline bundle относится к base source, а активен release. Для текущих образов используйте start --no-build; автоматической замены release нет.')
                if state.get('activeSourceRoot') and b.resolve_state_path(root, state['activeSourceRoot']) is None:
                    raise b.BootstrapError('Runtime active source path повреждён.')
                if state.get('activeSourceRoot') and not (b.resolve_state_path(root, state['activeSourceRoot']) / b.COMPOSE_RELATIVE_PATH).is_file():
                    raise b.BootstrapError('Runtime active source отсутствует.')
                # Preserve observed transport configuration; never silently use caller defaults.
                old = {k: os.environ.get(k) for k in RELAY_ENV.values()}
                try:
                    for key, val in state.get('relayEnvironment', {}).items():
                        if key in RELAY_ENV.values():
                            os.environ[key] = val
                    return args.func(args, root)
                finally:
                    for key, val in old.items():
                        if val is None:
                            os.environ.pop(key, None)
                        else:
                            os.environ[key] = val
        if args.command in {'logs', 'doctor'}:
            check_engine(b, root, value)
        if args.command == 'status':
            try:
                check_engine(b, root, value)
            except (b.BootstrapError, OSError, subprocess.TimeoutExpired) as exc:
                if args.json:
                    state = b.load_state(root)
                    print(json.dumps({'schema': b.LAUNCHER_STATUS_SCHEMA, 'component': 'web',
                                      'installed': bool(state), 'running': None, 'version': state.get('appVersion'),
                                      'revision': None, 'url': None, 'values': {}, 'detail': 'Docker не подтверждён',
                                      'problems': [str(exc)]}, ensure_ascii=False))
                    return 0
                raise
        return args.func(args, root)
    if checkout == root:
        raise b.BootstrapError('Runtime marker отсутствует.')
    if args.command == 'bundle-import':
        # Avoid replacing tags in an unadopted live deployment.
        with operation_lock(b, root):
            engine(b, checkout)
            require_empty(b, checkout)
            return args.func(args, checkout)
    if dry or args.command in {'status', 'doctor', 'logs'}:
        if args.command == 'start' and dry:
            print(f'Постоянный runtime при первом запуске: {root}')
        return args.func(args, checkout)
    if args.command != 'start':
        raise b.BootstrapError('Постоянный runtime не зарегистрирован. Выполните adopt-running или первый start.')
    if args.no_build and not args.offline:
        raise b.BootstrapError('Первый start --no-build без проверенного runtime запрещён; используйте start или --offline.')
    with operation_lock(b, root):
        if marker(b, root):
            raise b.BootstrapError('Runtime появился параллельно. Повторите команду.')
        identity = engine(b, checkout)
        provision_fresh(b, checkout, root, identity, args.offline)
        check_engine(b, root, marker(b, root))
        require_empty(b, root)
        return args.func(args, root)
