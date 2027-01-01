#!/usr/bin/env bash
# p2pKanban Lab · bash build.sh --help
set -Eeuo pipefail
umask 077
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
[[ -f "$root/tools/ecosystem/lab.py" ]] || {
  echo "Запустите build.sh из состава применённого патча p2pKanban." >&2
  exit 2
}
export PATH="$HOME/.local/bin:$PATH" GIT_OPTIONAL_LOCKS=0
command -v python3 >/dev/null || { echo "Нужен python3 версии 3.11+" >&2; exit 2; }
# -I ignores PYTHONPATH and the caller's working directory. -B keeps projectDir clean.
exec python3 -IB - "$root" "$@" <<'PY'
import argparse
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile
import zipfile

if sys.version_info < (3, 11) or platform.system() != 'Linux' or platform.machine() != 'x86_64':
    sys.exit('Для P16 нужен Linux x86_64 и Python 3.11+.')
import fcntl

root = Path(sys.argv[1])
sys.path.insert(0, str(root/'tools/ecosystem'))
import lab

parser = argparse.ArgumentParser(prog='bash build.sh', description='Подписанный p2pKanban Lab ARM64 через rn-apk P16')
mode = parser.add_mutually_exclusive_group()
mode.add_argument('--check', action='store_true', help='локально проверить копию и CLI, без SDK и ключа')
mode.add_argument('--doctor', action='store_true', help='подготовить SDK и проверить подпись без сборки')
mode.add_argument('--probe', action='store_true', help='дополнительно проверить модель Gradle без APK')
def path(value):
    return Path(value).expanduser().resolve()
parser.add_argument('--out', type=path, default=path('~/kanban-lab-dist'), help='каталог выпуска и логов')
parser.add_argument('--archive', type=path, help='установить CLI из проверенного ZIP P16')
parser.add_argument('--artifact-dir', type=path, help='заранее загруженные архивы bootstrap P16')
parser.add_argument('--keystore', type=path, help='первичный импорт прежнего .p12 или его ZIP')
parser.add_argument('--password-file', type=path, help='соответствующий .txt или его ZIP')
a = parser.parse_args(sys.argv[2:])
if bool(a.keystore) != bool(a.password_file) or (a.check and a.keystore):
    parser.error('Для импорта передайте оба файла вместе с --doctor либо при выпуске, без --check.')

phase = 'каталоги'
def external(folder):
    lab.require('archives' not in folder.parts and not folder.is_relative_to(root)
                and not any((p/'.devctl'/f).exists() for p in (folder, *folder.parents)
                            for f in ('state.json', 'workspace.json')),
                f'Нужен путь вне workspace и archives — {folder}')

def run(log):
    def step(name):
        global phase
        phase = name
        print('Lab · ' + name, flush=True)
        print(name, file=log, flush=True)
    step('проверка исходников')
    with tempfile.TemporaryDirectory(dir=a.out, prefix='.lab-') as name:
        tmp = Path(name)
        os.chdir(tmp)
        src = tmp/'mobile'
        inputs, commit = lab.source_copy(root, tmp)
        info = lab.stage(inputs, src, commit)
        print(f"{info['patchId']} / r{info['boardRevision']} / {info['versionName']} ({info['versionCode']})",
              commit or 'копия без Git', flush=True)
        step('rn-apk ' + lab.P16)
        if a.archive:
            directory = (Path.home()/'.local/bin').resolve()
            external(directory)
            lab.install(a.archive, directory)
            os.environ['RN_APK_BIN'] = str(directory/'rn-apk')
        tool = lab.binary()
        print(tool, flush=True)
        if a.check:
            print('Копия и CLI готовы. SDK и ключ не проверялись.')
            return
        if a.artifact_dir:
            lab.require(a.artifact_dir.is_dir(), 'Нет каталога --artifact-dir')
        step('профиль Lab')
        identities = lab.capture([tool, 'key', 'list']).splitlines()
        exists = any(line.split()[:1] == [lab.IDENTITY] for line in identities)
        if not exists:
            lab.require(a.keystore, 'Нет p2pkanban-lab. Укажите --keystore и --password-file с прежними файлами.')
            for source in (a.keystore, a.password_file):
                external(source)
                lab.require(source.is_file(), 'Не найден один из файлов импорта')
        elif a.keystore:
            print('Профиль существует. Импорт пропущен, проверяю отпечаток.')
        step('bootstrap')
        jdk, bt = lab.android_tools(tool, a.artifact_dir, log)
        step('сертификат Lab')
        if not exists:
            with tempfile.TemporaryDirectory(dir=tmp) as private:
                key = lab.credential(a.keystore, Path(private), '.p12')
                password = lab.credential(a.password_file, Path(private), '.txt')
                lab.import_key(key, password, (tool, jdk))
        lab.check_key(tool, jdk)
        if a.doctor:
            print('SDK и сертификат Lab проверены.')
            return
        step('Gradle probe' if a.probe else 'сборка, подпись и проверка APK')
        lab.release(tool, jdk, bt, src, a.out, info, a.probe, log)
        print('OK', file=log)

def main():
    lab.require('archives' not in root.parts, 'Не запускайте выпуск из archives')
    if '/' in os.getenv('RN_APK_BIN', ''):
        os.environ['RN_APK_BIN'] = str(path(os.environ['RN_APK_BIN']))
    if a.out.exists():
        lab.require(a.out.is_dir(), 'Путь --out занят файлом')
    cache = path(os.getenv('XDG_CACHE_HOME') or '~/.cache')
    data = path(os.getenv('XDG_DATA_HOME') or '~/.local/share')
    for folder in (a.out, cache, data):
        external(folder)
    a.out.mkdir(mode=0o700, parents=True, exist_ok=True)
    for folder in (a.out, cache):
        disk = next(p for p in (folder, *folder.parents) if p.exists())
        free = shutil.disk_usage(disk).free / 2**30
        print(f'{folder} — свободно {free:.1f} ГиБ', flush=True)
        if free < 15:
            print('Мало места для первого запуска. Рекомендуется от 15 ГиБ.', file=sys.stderr)
        if os.statvfs(disk).f_flag & os.ST_NOEXEC:
            print('Раздел noexec. Для инструментов нужен исполняемый раздел.', file=sys.stderr)
    os.environ.update(TMPDIR=str(a.out), XDG_CACHE_HOME=str(cache), XDG_DATA_HOME=str(data))
    tempfile.tempdir = str(a.out)
    with (a.out/'.lab.lock').open('a') as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            sys.exit('В этом каталоге уже идёт выпуск Lab.')
        with tempfile.NamedTemporaryFile(mode='w+', dir=a.out, prefix='lab-', suffix='.log', delete=False) as log:
            print('Журнал —', log.name, flush=True)
            try:
                run(log)
            except Exception:
                log.seek(0)
                text = log.read().lower()
                if any(x in text for x in ('enospc', 'no space left', 'disk quota')):
                    print('Проверьте df -h и df -i для кэша и --out.', file=sys.stderr)
                elif any(x in text for x in ('outofmemory', 'daemon disappeared', 'killed', 'oom')):
                    print('Проверьте RAM, swap и журнал OOM. Закройте лишние сборки Gradle.', file=sys.stderr)
                elif phase == 'bootstrap' or any(x in text for x in ('tls', 'certificate', 'resolve host', 'timeout', 'fetch', 'pkix', 'redirect')):
                    print('Проверьте сеть, часы и доступ к Gradle/GitHub, Maven, npm. Сохраните кэш. Для bootstrap доступен --artifact-dir. Для прокси см. RN_APK_HTTPS_PROXY, RN_APK_CA_FILE и RN_APK_JAVA_TRUST_STORE.', file=sys.stderr)
                elif phase.startswith('rn-apk'):
                    print('Проверьте --archive, RN_APK_BIN, glibc 2.39+ и libgcc_s.', file=sys.stderr)
                elif phase == 'сертификат Lab':
                    print('Проверьте XDG_DATA_HOME, пару файлов и отпечаток. Не генерируйте другой ключ.', file=sys.stderr)
                elif phase.startswith('сборка'):
                    print('Повторите с --probe для проверки Gradle. Сверьте версии, package-lock и первую ошибку P16.', file=sys.stderr)
                raise

try:
    main()
except KeyboardInterrupt:
    sys.exit(130)
except subprocess.CalledProcessError as e:
    print(f'Lab · {phase} · {Path(e.cmd[0]).name} завершился с кодом {e.returncode}', file=sys.stderr)
    sys.exit(e.returncode if e.returncode > 0 else 128 - e.returncode)
except (ValueError, KeyError, OSError, zipfile.BadZipFile, RuntimeError) as e:
    sys.exit(f'Lab · {phase} · {e}')
PY
