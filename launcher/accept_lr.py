#!/usr/bin/env python3
"""L-R5 host acceptance. Observations only; no stop, start, delete or reboot.
Run from a standalone copy of launcher 0.5.3, outside UserTestSpace.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import uuid
from datetime import datetime, timezone

from launcher_app import discovery, management

SCHEMA = 'p2pkanban-lr5/1'
HERE = Path(__file__).resolve().parent
STAGES = ('before', 'switched', 'rebooted', 'stopped', 'restarted')
SERVICES = discovery.SERVICES | {'bootstrap-init'}


class Rejected(ValueError):
    pass


def require(value, message):
    if not value:
        raise Rejected(message)


def obj(path):
    value = json.loads(path.read_text(encoding='utf-8'))
    require(isinstance(value, dict), 'Некорректный JSON object')
    return value


def command(label, argv, *, cwd=HERE, env=None, timeout=180):
    # Never print stdout/stderr of a failed child: those may contain private data.
    try:
        done = subprocess.run(argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              text=True, encoding='utf-8', timeout=timeout)
    except (OSError, subprocess.TimeoutExpired, UnicodeError) as exc:
        raise Rejected(f'{label}: не выполнено ({type(exc).__name__})') from None
    require(done.returncode == 0, f'{label}: exit={done.returncode}')
    return done.stdout.strip()


def json_command(label, argv, **kw):
    try:
        value = json.loads(command(label, argv, **kw))
    except ValueError:
        raise Rejected(f'{label}: нет подтверждённого JSON') from None
    require(isinstance(value, dict), f'{label}: нет JSON object')
    return value


def python_cmd(script, *args):
    return [sys.executable, '-B', str(script), *args]


def docker(*args):
    return command('Docker ' + ' '.join(args[:2]), ['docker', *args], timeout=30)


def hash_file(path):
    h = hashlib.sha256()
    with path.open('rb') as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b''):
            h.update(chunk)
    return h.hexdigest()


def hash_obj(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, ensure_ascii=False).encode()).hexdigest()


def is_under(path, parent):
    return path == parent or parent in path.parents


def uts_root(path):
    path = path.absolute()
    require(path == path.resolve() and 'UserTestSpace' in path.parts[:-1],
            'Укажите канонический каталог копии внутри UserTestSpace (не сам UserTestSpace)')
    require((path / 'ecosystem.json').is_file() and (path / 'launcher/launcher.py').is_file(),
            'UTS-копия не содержит ecosystem.json/launcher')
    return path


def validate_layout(session, old, new):
    runtime = management.runtime_root()
    require('UserTestSpace' not in HERE.parts and not (HERE.parent / 'ecosystem.json').exists(),
            'Запускайте приёмку из standalone launcher вне UTS и checkout')
    require(not is_under(old, new) and not is_under(new, old), 'Нужны две непересекающиеся UTS-копии')
    require(session == session.resolve() and 'UserTestSpace' not in session.parts,
            'Каталог отчёта должен быть каноническим и вне UTS')
    for path in (old, new, runtime, HERE):
        require(not is_under(session, path) and not is_under(path, session), 'Каталог отчёта пересекается с UTS/runtime/launcher')
    for path in (old, new):
        require(not is_under(runtime, path) and not is_under(HERE, path), 'Runtime/standalone внутри UTS')


def inspect_launcher(directory, runtime, state):
    """Use actual CLI of this copy with isolated launcher cache/registry."""
    with tempfile.TemporaryDirectory(prefix='lr5-launcher-') as home:
        env = dict(os.environ, P2PKANBAN_LAUNCHER_HOME=home)
        script = directory / 'launcher.py'
        def cli(*args):
            return command('launcher ' + ' '.join(args[:3]), python_cmd(script, *args), cwd=directory, env=env)
        def cli_json(*args):
            return json.loads(cli(*args))
        status = cli_json('status', '--offline', '--json')
        require(status.get('schema') == 'p2p-kanban-launcher-state/1', 'Неверная схема launcher status')
        require(status.get('launcher', {}).get('version') == '0.5.3', 'Нужен launcher 0.5.3 во всех копиях')
        rows = {r['id']: r for r in status['components']}
        web, abl = rows['web'], rows['abl']
        expected_root = None if directory == HERE else str(directory.parent)
        require(status['ecosystem']['root'] == expected_root, 'Launcher использует другой checkout')
        require(web['managementRoute'] == 'runtime' and web['managementTarget'] == str(runtime)
                and web['actionBlock'] is None and web['status']['state'] == state
                and web['status']['localEngine'] is True, 'Web: неверный статус/маршрут')
        require(abl['managementRoute'] == 'package' and abl['actionBlock'] is None
                and abl['status']['state'] == 'installed', 'ABL: неверный статус/маршрут')
        doctor = cli_json('doctor', '--offline', '--json')
        drows = {r['id']: r for r in doctor['directions']}
        for name, row in [('web', web), ('abl', abl)]:
            d = drows[name]
            require(all(d.get(k) == row.get(k) for k in ('managementRoute', 'managementTarget', 'actionBlock'))
                    and d['status']['state'] == row['status']['state'], 'doctor расходится со status: ' + name)
        actions = {}
        for name, target in [('web', runtime), ('abl', directory)]:
            entry = cli_json('actions', name, '--json')['entry']
            require(entry['_route'] == ('runtime' if name == 'web' else 'package')
                    and entry['_target'] == str(target), 'CLI actions: неправильный маршрут ' + name)
            actions[name] = sorted(a['id'] for a in entry['actions'])
        require({'start','stop','update','rollback','status','doctor','logs','remove'} <= set(actions['web'])
                and 'install' not in actions['web'], 'Web: отсутствуют действия установленного приложения')
        require({'launch','remove','status'} <= set(actions['abl']) and 'install' not in actions['abl'], 'ABL: отсутствуют действия пакета')
        if directory == HERE:
            require('update' not in actions['abl'], 'Standalone неожиданно предлагает сборку ABL')
        # Execute real launcher dry-run, not a reconstruction of command arguments.
        for action in ('start', 'stop'):
            text = cli('run', 'web', action, '--dry-run')
            require(f'  в {runtime}' in text.splitlines(), 'Dry-run web выполняется не в runtime')
        text = cli('run', 'abl', 'remove', '--dry-run')
        require(f'  в {directory}' in text.splitlines(), 'Dry-run ABL выполняется не через launcher adapter')
        # Parse delegated status, not merely its exit code (status may return unknown).
        for name in ('web', 'abl'):
            text = cli('run', name, 'status')
            value = None
            for match in re.finditer(r'(?m)^\{', text):
                try:
                    candidate, _ = json.JSONDecoder().raw_decode(text[match.start():])
                except ValueError:
                    continue
                if isinstance(candidate, dict) and candidate.get('schema') == 'p2p-kanban-launcher-status/1':
                    value = candidate
                    break
            require(value and value.get('component') == name and value.get('installed') is True
                    and (name != 'web' or value.get('running') is (state == 'running')),
                    'Delegated status не подтвердил установку: ' + name)
        saved = obj(runtime / '.dev-bootstrap/container-stack.json')
        if any(isinstance(item, dict) and not item.get('rolledBackAt') for item in saved.get('releaseHistory', [])):
            text = cli('run', 'web', 'rollback', '--dry-run')
            require(f'  в {runtime}' in text.splitlines(), 'Rollback dry-run вне runtime')
        return {'directory': str(directory), 'webState': state, 'runtime': str(runtime),
                'webTag': web['status']['imageTag'], 'webValues': web['status']['values'],
                'ablVersion': abl['status']['version'], 'actions': actions}


def inventory(stopped):
    engine = docker('info', '--format', '{{.ID}}')
    require(engine and engine != '<no value>', 'Docker daemon ID отсутствует')
    ids = docker('ps', '--all', '--no-trunc', '--filter', f'label=com.docker.compose.project={discovery.PROJECT}',
                 '--format', '{{.ID}}').splitlines()
    require(len(ids) <= 8 and len(ids) == len(set(ids)) and all(re.fullmatch(r'[0-9a-f]{64}', i) for i in ids), 'Неоднозначный Docker inventory')
    if stopped:
        require(not ids, 'После штатного compose down контейнеров не должно остаться')
    containers = {}
    if ids:
        fmt = ('{{json .Id}}\t{{json .Image}}\t{{json (index .Config.Labels "com.docker.compose.service")}}')
        for line in docker('inspect', '--type', 'container', '--format', fmt, *ids).splitlines():
            cid, image, service = (json.loads(x) for x in line.split('\t'))
            require(service in SERVICES and service not in containers and cid in ids
                    and re.fullmatch(r'sha256:[0-9a-f]{64}', image), 'Неоднозначная identity контейнера/образа')
            containers[service] = {'id': cid, 'image': image}
    require(set(containers) == (set() if stopped else SERVICES) and len(containers) == len(ids), 'Неполный web deployment')
    fmt = ('{{json .Name}}\t{{json .Driver}}\t{{json .CreatedAt}}\t'
           '{{json (index .Labels "com.docker.compose.project")}}\t{{json (index .Labels "com.docker.compose.volume")}}')
    volumes = {}
    for line in docker('volume', 'inspect', '--format', fmt, *sorted(discovery.VOLUMES)).splitlines():
        name, driver, created, project, label = (json.loads(x) for x in line.split('\t'))
        require(name in discovery.VOLUMES and name not in volumes and driver == 'local' and bool(created)
                and project == discovery.PROJECT and label == name[len(discovery.PROJECT)+1:], 'Не подтверждена identity тома')
        volumes[name] = {'driver': driver, 'created': created}
    require(set(volumes) == discovery.VOLUMES, 'Не подтверждены оба тома')
    return {'engine': engine, 'containers': containers, 'volumes': volumes}


def database(container, canary):
    # Only a synthetic LR5 marker, no production card contents, no credentials.
    title = 'LR5-' + str(uuid.UUID(canary))
    sql = ('BEGIN READ ONLY; SELECT system_identifier FROM pg_control_system(); '
           "SELECT count(*)::text || ':' || coalesce(min(md5(id::text || ':' || board_id::text || ':' || column_id::text)), '') "
           f"FROM cards WHERE title = '{title}' AND deleted_at IS NULL AND archived_at IS NULL; COMMIT;")
    lines = docker('exec', container, 'psql', '-X', '-qAt', '-v', 'ON_ERROR_STOP=1', '-U', 'p2pkanban', '-d', 'p2pkanban', '-c', sql).splitlines()
    require(len(lines) == 2 and re.fullmatch(r'[0-9]+', lines[0]) and re.fullmatch(r'1:[0-9a-f]{32}', lines[1]),
            'PostgreSQL: не подтверждён ровно один живой тестовый маркер LR5')
    return {'systemIdentifier': lines[0], 'canaryIdentity': lines[1][2:]}


def release_evidence(runtime):
    saved = obj(runtime / '.dev-bootstrap/container-stack.json')
    history = saved.get('releaseHistory', [])
    require(isinstance(history, list), 'Некорректная releaseHistory')
    releases = (runtime / '.dev-bootstrap/releases').resolve()
    def source(raw):
        if raw is None:
            result = runtime
        else:
            require(isinstance(raw, str) and not Path(raw).is_absolute(), 'Некорректный путь релиза')
            result = (runtime / raw).resolve()
            require(releases in result.parents, 'Релиз вне runtime')
        require((result / 'deploy/bootstrap/compose.yaml').is_file(), 'Нет Compose файла релиза')
        return str(result.relative_to(runtime))
    active = source(saved.get('activeSourceRoot'))
    for item in history:
        require(isinstance(item, dict), 'Некорректная запись истории')
        source(item.get('sourceRoot')); source(item.get('previousSourceRoot'))
        if item.get('backup'):
            backup = (runtime / item['backup']).resolve()
            require(not Path(item['backup']).is_absolute() and (runtime / '.dev-bootstrap/backups').resolve() in backup.parents
                    and backup.is_file(), 'Отсутствует backup из истории')
    require(isinstance(saved.get('imageTag'), str) and type(saved.get('webPort')) is int
            and saved.get('bindAddress') in ('127.0.0.1','0.0.0.0'), 'Некорректные поля runtime state')
    return {'activeSource': active, 'historyCount': len(history), 'historyDigest': hash_obj(history),
            'tag': saved.get('imageTag'), 'port': saved.get('webPort'), 'bind': saved.get('bindAddress')}


def collect(stage, copies, canary):
    runtime = management.runtime_root()
    stopped = stage == 'stopped'
    expected = 'stopped' if stopped else 'running'
    rows = [inspect_launcher(directory, runtime, expected) for directory in copies]
    for row in rows[1:]:
        require(all(row[k] == rows[0][k] for k in ('webState','runtime','webTag','webValues','ablVersion')), 'Копии launcher расходятся')
    # Only after launcher has validated the local engine and target.
    rs = json_command('runtime-status', python_cmd(runtime / 'bootstrap.py', 'runtime-status'), cwd=runtime)
    require(rs['phase'] == 'ready' and rs['root'] == str(runtime) and rs['daemonMatches'] is True, 'Runtime не готов')
    legacy = rs.get('legacyRoot')
    if stage == 'before' and isinstance(legacy, str) and 'UserTestSpace' in Path(legacy).parts and Path(legacy).exists():
        require(any(is_under(Path(legacy).resolve(), copy.parent) for copy in copies if copy != HERE),
                'Одна из UTS-копий должна содержать прежний deployment root L-R2')
    cs = json_command('control-autostart', python_cmd(runtime / 'tools/control_autostart.py', 'status', *([] if stopped else ['--require-ready'])), cwd=runtime)
    require(cs['root'] == str(runtime) and cs['bootEnabled'] is True and cs['deploymentStatus'] == expected and cs['unit'].get('ActiveState') == 'active'
            and (cs['controlReady'] is False if stopped else cs['verifiedReady'] is True and cs['controlCurrent'] is True),
            'Control plane не в ожидаемом состоянии')
    inv = inventory(stopped)
    require(inv['engine'] == rs['engineId'], 'Docker daemon сменился во время наблюдения')
    release = release_evidence(runtime)
    require(rows[0]['webTag'] == release['tag'] and rows[0]['webValues'] ==
            {'port':release['port'], 'listen':'lan' if release['bind']=='0.0.0.0' else 'local'}, 'Launcher и runtime расходятся по tag/port/bind')
    binary = Path('/usr/bin/p2pkanban')
    files = command('pacman package files', ['pacman', '-Qlq', 'p2pkanban']).splitlines()
    require(str(binary) in files and binary.is_file() and os.access(binary, os.X_OK), 'ABL executable не подтверждён')
    boot = str(uuid.UUID(Path('/proc/sys/kernel/random/boot_id').read_text().strip()))
    return {'stage': stage, 'at': datetime.now(timezone.utc).isoformat(), 'bootId': boot, 'runtime': str(runtime),
            'copies': rows, 'inventory': inv, 'release': release,
            'database': None if stopped else database(inv['containers']['postgres']['id'], canary),
            'abl': {'version': rows[0]['ablVersion'], 'binarySha256': hash_file(binary)},
            'control': {'bootEnabled': cs['bootEnabled'], 'ready': cs['controlReady'], 'current': cs['controlCurrent']},
            'legacyRootPresent': bool(isinstance(legacy, str) and Path(legacy).exists())}


def compare(base, current, previous):
    stage = current['stage']
    require(stage in STAGES[1:] and previous['stage'] == STAGES[STAGES.index(stage)-1], 'Нарушена последовательность этапов')
    require(base['runtime'] == current['runtime'], 'Путь постоянного runtime изменился')
    a, b = base['inventory'], current['inventory']
    require(a['engine'] == b['engine'] and a['volumes'] == b['volumes'], 'Docker daemon/volume identity изменилась')
    require(base['release'] == current['release'] and base['abl'] == current['abl'], 'Релиз, настройки web или ABL изменились')
    require(current['bootId'] != previous['bootId'] if stage == 'rebooted' else current['bootId'] == previous['bootId'], 'Не подтверждён требуемый переход boot_id')
    if stage != 'stopped':
        require(base['database'] == current['database'], 'PostgreSQL cluster или тестовый маркер изменился')
        require({k:v['image'] for k,v in a['containers'].items()} == {k:v['image'] for k,v in b['containers'].items()}, 'Изменились image IDs')
        if stage != 'restarted':
            require(a['containers'] == b['containers'], 'Контейнеры пересозданы до разрешённого stop/start')
        else:
            require(not ({v['id'] for v in a['containers'].values()} & {v['id'] for v in b['containers'].values()}), 'После down/start ожидались новые container IDs')
    else:
        require(b['containers'] == {} and current['database'] is None, 'Не подтверждён остановленный deployment')


def write_report(path, data):
    # Exclusive publication, no overwriting an earlier stage, private reports.
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, 'w', encoding='utf-8') as f:
        json.dump(data, f, ensure_ascii=False, indent=2)
        f.write('\n'); f.flush(); os.fsync(f.fileno())


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('stage', choices=STAGES)
    p.add_argument('--session', required=True, type=Path)
    p.add_argument('--old-uts', type=Path)
    p.add_argument('--new-uts', type=Path)
    p.add_argument('--canary', type=str, help='UUID в заголовке отдельной тестовой карточки LR5-<UUID>')
    args = p.parse_args(argv)
    try:
        require(sys.platform.startswith('linux') and os.getuid() != 0, 'Требуется Linux, обычный владелец runtime')
        session = args.session.expanduser().absolute()
        require(not session.is_symlink(), 'Session symlink запрещён')
        if args.stage == 'before':
            require(args.old_uts and args.new_uts and args.canary, 'before: нужны --old-uts --new-uts --canary')
            old, new = uts_root(args.old_uts.expanduser()), uts_root(args.new_uts.expanduser())
            canary = str(uuid.UUID(args.canary))
            validate_layout(session, old, new)
            require(not session.exists(), 'Session уже существует; выберите новый путь')
            copies = [old / 'launcher', new / 'launcher', HERE]
            current = collect(args.stage, copies, canary)
            session.mkdir(mode=0o700, parents=True, exist_ok=False)
            metadata = {'old': str(old), 'new': str(new), 'standalone': str(HERE), 'canary': canary}
        else:
            require(not (args.old_uts or args.new_uts or args.canary), 'Параметры фиксируются на before')
            require(session.is_dir() and session.stat().st_uid == os.getuid() and not session.stat().st_mode & 0o077, 'Session должна быть приватной')
            baseline = obj(session / 'before.json')
            require(baseline['schema'] == SCHEMA, 'Неверная схема baseline')
            metadata = baseline['session']
            require(metadata['standalone'] == str(HERE), 'Используйте прежнюю standalone копию')
            old, new = Path(metadata['old']), Path(metadata['new'])
            validate_layout(session, old, new)
            require(not old.exists() and not old.is_symlink(), 'Старая UTS-копия ещё существует')
            copies = [HERE]
            if args.stage == 'switched':
                require(uts_root(new) == new, 'Новая UTS-копия отсутствует')
                copies.insert(0, new / 'launcher')
            else:
                require(not new.exists() and not new.is_symlink(), 'Новая UTS-копия ещё существует')
            require(not (session / (args.stage + '.json')).exists(), 'Этап уже зафиксирован')
            prior_name = STAGES[STAGES.index(args.stage)-1]
            previous = obj(session / (prior_name + '.json'))
            require(baseline['result'] == 'PASS' and baseline['observation']['stage'] == 'before'
                    and previous['schema'] == SCHEMA and previous['session'] == metadata and previous['result'] == 'PASS', 'Предыдущий этап не подтверждён')
            current = collect(args.stage, copies, metadata['canary'])
            compare(baseline['observation'], current, previous['observation'])
        report = {'schema': SCHEMA, 'session': metadata, 'result': 'PASS', 'level': 'B-observation',
                  'observation': current, 'closure': 'D: UI/account checks pending'}
        write_report(session / (args.stage + '.json'), report)
        print(f'PASS {args.stage}: {session / (args.stage + ".json")}')
        if args.stage == 'restarted':
            print('B: пять наблюдений завершены; D: ручная проверка UI/данных ABL и web ещё обязательна.')
        return 0
    except (Rejected, OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
        # Do not expose unfiltered OS/JSON exception messages.
        detail = str(exc) if isinstance(exc, Rejected) else type(exc).__name__
        print(f'FAIL/OPEN {args.stage}: {detail}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    raise SystemExit(main())
