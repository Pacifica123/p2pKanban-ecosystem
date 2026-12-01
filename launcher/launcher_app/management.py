"""L-R4: installed-target routing; Docker labels are never executable paths."""
from __future__ import annotations

import json
import os
from pathlib import Path

from . import discovery, entry as entries, paths

SCHEMA = 'p2pkanban-persistent-runtime/1'
MARKER = '.dev-bootstrap/persistent-runtime.json'
SCRIPTS = ('bootstrap.py', 'tools/container_bootstrap.py', 'tools/resilient_bootstrap.py',
           'tools/update_control_plane.py', 'tools/persistent_runtime.py')
ABL_NATIVE = {'launch', 'remove', 'status'}


def runtime_root() -> Path:
    base = Path((os.environ.get('LOCALAPPDATA') or Path.home() / 'AppData/Local') if os.name == 'nt'
                else (os.environ.get('XDG_DATA_HOME') or Path.home() / '.local/share'))
    if not base.is_absolute():
        raise ValueError('Runtime data home должен быть абсолютным.')
    return base.resolve() / 'p2pkanban' / 'web'


def read_object(path: Path) -> dict:
    value = json.loads(path.read_text(encoding='utf-8'))
    if not isinstance(value, dict):
        raise ValueError('not an object')
    return value


def runtime_check(observed: dict, run: discovery.Run = discovery.capture) -> tuple[Path | None, str | None]:
    """None,None = no runtime; error = fail closed, not a checkout fallback."""
    try:
        root = runtime_root()
        if root.is_symlink() or root.parent.is_symlink():
            raise ValueError('symlink runtime')
        if not root.exists():
            return None, None
        if any((p / '.git').exists() or (p / '.devctl/workspace.json').exists() or p.name == 'UserTestSpace'
               for p in (root, *root.parents)):
            raise ValueError('runtime внутри workspace')
        if os.name != 'nt' and (root.stat().st_uid != os.getuid() or root.stat().st_mode & 0o077
                or root.parent.stat().st_uid != os.getuid() or root.parent.stat().st_mode & 0o022):
            raise ValueError('владелец/права runtime')
        for rel in (*SCRIPTS, MARKER):
            p = root / rel
            if not p.is_file() or any(q.is_symlink() for q in (p, *p.parents) if q != root and root in q.parents):
                raise ValueError('runtime scripts/marker отсутствуют или symlink')
        marker = read_object(root / MARKER)
        if (marker.get('schema') != SCHEMA or marker.get('root') != str(root)
                or marker.get('composeProject') != discovery.PROJECT or marker.get('phase') != 'ready'
                or not isinstance(marker.get('engineId'), str) or not marker['engineId']):
            raise ValueError('marker не ready или не соответствует runtime')
        if not observed.get('localEngine') or observed['state'] == 'unknown':
            raise ValueError('локальный Docker deployment не подтверждён')
        code, out, _ = run(['docker', 'info', '--format', '{{.ID}}'], 10)
        if code or out.strip() != marker['engineId']:
            raise ValueError('Docker daemon не соответствует marker')
        state_path = root / '.dev-bootstrap/container-stack.json'
        if state_path.is_symlink():
            raise ValueError('state symlink')
        saved = read_object(state_path) if state_path.exists() else {}
        if observed['state'] == 'absent':
            if saved:
                raise ValueError('state есть, deployment отсутствует')
        else:
            values = observed.get('values', {})
            if (not saved or not observed.get('imageTag') or saved.get('imageTag') != observed['imageTag']
                    or values.get('port') is None or saved.get('webPort') != values['port']
                    or values.get('listen') not in ('local', 'lan')
                    or saved.get('bindAddress', '127.0.0.1') != ('0.0.0.0' if values['listen'] == 'lan' else '127.0.0.1')):
                raise ValueError('runtime state и Docker inventory расходятся')
        return root, None
    except (OSError, ValueError, TypeError, KeyError) as exc:
        return None, f'Web runtime не подтверждён: {exc}. Действия заблокированы; проверьте runtime-status.'


def observe_web(run: discovery.Run = discovery.capture) -> dict:
    """L-R5: compose down leaves volumes, not stopped containers. Only explicit
    stopped runtime + exact local volume evidence can refine unknown to stopped."""
    observed = discovery.web(run)
    if not observed.get('residualOnly'):
        return observed
    try:
        root = runtime_root()
        saved = read_object(root / '.dev-bootstrap/container-stack.json')
        port, bind, tag = saved.get('webPort'), saved.get('bindAddress', '127.0.0.1'), saved.get('imageTag')
        if (saved.get('status') != 'stopped' or type(port) is not int or not 1 <= port <= 65535
                or bind not in ('127.0.0.1', '0.0.0.0') or not isinstance(tag, str) or not tag):
            return observed
        if not discovery._local_engine(run):
            return observed
        candidate = {**observed, 'state': 'stopped', 'localEngine': True, 'imageTag': tag,
                     'values': {'port': port, 'listen': 'lan' if bind == '0.0.0.0' else 'local'},
                     'version': saved.get('appVersion'), 'detail': 'Runtime штатно остановлен; оба тома сохранены.'}
        target, block = runtime_check(candidate, run)
        if block or target != root:
            return observed
        names = sorted(discovery.VOLUMES)
        fmt = ('{{json .Name}}\t{{json .Driver}}\t'
               '{{json (index .Labels "com.docker.compose.project")}}\t'
               '{{json (index .Labels "com.docker.compose.volume")}}')
        code, out, _ = run(['docker', 'volume', 'inspect', '--format', fmt, *names], 15)
        rows = [tuple(json.loads(x) for x in line.split('\t')) for line in out.splitlines()]
        expected = {(n, 'local', discovery.PROJECT, n[len(discovery.PROJECT)+1:]) for n in names}
        if code or len(rows) != len(expected) or set(rows) != expected:
            return observed
        raw = saved.get('activeSourceRoot')
        source = (root / raw).resolve() if isinstance(raw, str) and raw else root
        if (raw and (not isinstance(raw, str) or Path(raw).is_absolute()
                     or (root / '.dev-bootstrap/releases').resolve() not in source.parents)):
            return observed
        if not (source / 'deploy/bootstrap/compose.yaml').is_file():
            return observed
        return candidate
    except (OSError, ValueError, TypeError, KeyError):
        return observed


def bundled(component: str) -> dict:
    return entries.check(read_object(paths.LAUNCHER_DIR / 'assets' / f'{component}-entry.json'), component)


def select(root: Path | None, component: str, observed: dict | None = None,
           run: discovery.Run = discovery.capture) -> dict:
    """Select entry for CLI/UI. Source checkout and management target are independent."""
    info = entries.load(root, component)
    info.update(route='checkout', target=str(root / component) if root else None, block=None)
    if component not in ('web', 'abl') or observed is None:
        return info
    if component == 'web':
        target, block = runtime_check(observed, run)
        if block:
            return {**info, 'block': block}
        if target is not None:
            entry = bundled('web')
            if observed['state'] != 'absent':
                entry['actions'] = [a for a in entry['actions'] if a['id'] != 'install']
            else:
                entry['actions'] = [a for a in entry['actions'] if a['id'] in ('install', 'status', 'doctor')]
                entry['profiles'] = []
                next(a for a in entry['actions'] if a['id'] == 'install')['help'] = 'Первый запуск из сохранённого runtime; checkout не используется.'
            entry.update(_route='runtime', _target=str(target))
            return dict(available=True, entry=entry, error=None, route='runtime', target=str(target), block=None)
        return {**info, 'block': discovery.web_action_block(observed, root)}
    if observed['state'] == 'unknown':
        return {**info, 'block': 'Установка ABL не подтверждена: проверьте базу pacman.'}
    if observed['state'] != 'installed':
        return info
    entry = bundled('abl')
    native = [a for a in entry['actions'] if a['id'] in ABL_NATIVE]
    for a in native:
        a['argv'][1] = 'launcher_app/abl_installed.py'
    # Only source-dependent actions use checkout, if it actually has scripts.
    source = info['entry'] if info['available'] else None
    entry['actions'] = native + ([a for a in source['actions'] if a['id'] in ('update',)] if source else [])
    if source:
        entry['settings'] = source.get('settings', [])
    else:
        entry['settings'] = []
    entry.update(_route='package', _target=str(paths.LAUNCHER_DIR))
    return dict(available=True, entry=entry, error=None, route='package', target=str(paths.LAUNCHER_DIR), block=None)
