#!/usr/bin/env python3
"""Manage the installed Arch package; no source tree or build tools needed."""
from __future__ import annotations
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

# Direct script entry, also importable for tests.
if __package__:
    from . import discovery
else:
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from launcher_app import discovery

PACKAGE = 'p2pkanban'
BINARY = '/usr/bin/p2pkanban'


def main(argv=None):
    parser = argparse.ArgumentParser()
    parser.add_argument('action', choices=('status', 'launch', 'remove'))
    parser.add_argument('--json', action='store_true')
    parser.add_argument('--dry-run', action='store_true')
    args = parser.parse_args(argv)
    status = discovery.abl()
    if status['state'] == 'unknown':
        print('pacman DB не подтверждена.', file=sys.stderr)
        return 2
    installed = status['state'] == 'installed'
    if args.action == 'status':
        print(json.dumps(dict(schema='p2p-kanban-launcher-status/1', component='abl', installed=installed,
                              running=None, version=status['version'], revision=None, url=None, values={},
                              detail=status['detail'], problems=[]), ensure_ascii=False))
        return 0
    if not installed:
        print('Пакет не установлен.', file=sys.stderr)
        return 2
    if args.action == 'launch':
        code, out, _ = discovery.capture(['pacman', '-Qlq', PACKAGE], 10)
        if code or BINARY not in out.splitlines() or not Path(BINARY).is_file() or not os.access(BINARY, os.X_OK):
            print('Исполняемый файл пакета не подтверждён.', file=sys.stderr)
            return 2
        if not args.dry_run:
            subprocess.Popen([BINARY], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                             stderr=subprocess.DEVNULL, start_new_session=True)
        print(BINARY)
        return 0
    prefix = ['sudo'] if sys.stdin.isatty() and shutil.which('sudo') else ['pkexec'] if shutil.which('pkexec') else []
    pacman = '/usr/bin/pacman'
    command = [*prefix, pacman, '-R', '--noconfirm', PACKAGE]
    print(' '.join(command))
    print('Данные профиля и секреты остаются.')
    if args.dry_run:
        return 0
    if not prefix or not Path(pacman).is_file():
        print('Нужен sudo в терминале или pkexec.', file=sys.stderr)
        return 2
    code = subprocess.call(command)
    if code == 0:
        # Same receipt as abl/tools/user_install.py; no profile deletion.
        try:
            (Path(os.environ.get('XDG_STATE_HOME') or Path.home() / '.local/state') / 'p2pkanban/abl-user-install.json').unlink(missing_ok=True)
        except OSError:
            print('Не удалось удалить квитанцию установки.', file=sys.stderr)
    return code


if __name__ == '__main__':
    try:
        raise SystemExit(main())
    except OSError as error:
        print(str(error), file=sys.stderr)
        raise SystemExit(2)
