#!/usr/bin/env python3
"""Signed ARM64 builds of p2pKanban Lab from a disposable devctl copy."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[2]
LAB = 'dev.p2pkanban.mobile.lab'
IDENTITY = 'p2pkanban-lab'
ABI = 'arm64-v8a'
P16 = '0.4.0-p16.0'
CERT = Path(__file__).with_name('lab-cert.sha256').read_text().strip()
CLI_SHA256 = '064a4986f732a7e8e1535391761dd80beecef89043cdeb7472b45762b038a3a9'


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def read(path):
    return json.loads(path.read_text(encoding='utf-8'))


def profile(root):
    components = read(root / 'ecosystem.json')['components']
    mobile = next(item for item in components if item['id'] == 'mobile')
    require(mobile['lab'] == dict(applicationId=LAB, identity=IDENTITY, abi=ABI, certificateSha256=CERT)
            and re.fullmatch('[a-f0-9]{64}', CERT), 'Профиль Lab расходится с картой экосистемы')
    src = root / 'mobile'
    origin = read(root / 'board/board.json')['origin']
    patch, revision = origin['lastPatchId'], origin['boardRevision']
    require(re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._-]{0,127}', patch)
            and type(revision) is int and revision > 0, 'Недопустимый номер патча')
    cfg = read(src / 'app.json')['expo']
    version = cfg['version']
    code = cfg['android']['versionCode']
    lock = read(src / 'package-lock.json')
    gradle = (src / 'android/app/build.gradle').read_text()
    require(version == read(src / 'package.json')['version'] == lock['version']
            == lock['packages']['']['version'] == cfg['extra']['clientVersion']
            and type(code) is int and code > 35
            and re.search(rf'(?m)^\s*versionCode\s+{code}\s*$', gradle)
            and re.search(rf'(?m)^\s*versionName\s+"{re.escape(version)}"\s*$', gradle),
            'Проверьте versionCode и versionName в Gradle, Expo и npm')
    return dict(patchId=patch, boardRevision=revision, versionCode=code, versionName=version,
                applicationId=LAB, abi=ABI, certificateSha256=CERT)


def stage(root, dst, commit=None):
    info = profile(root)
    src = root / 'mobile'
    require(not dst.resolve().is_relative_to(root.resolve()), 'Временная копия должна быть вне проекта')
    # Copy project inputs only. Never copy credentials or local environment files.
    ignore = shutil.ignore_patterns('node_modules', '.git', '.gradle', '.cxx', 'build', 'local.properties',
                                    '.env*', '*.p12', '*.jks', '*.pem', '*.key', '*.log', '.npmrc', '.expo')

    def guarded(directory, names):
        skipped = ignore(directory, names)
        for name in set(names) - skipped:
            path = Path(directory) / name
            require(not path.is_symlink(), f'Недопустимая ссылка {path}')
            if name.endswith('.keystore') and path != src / 'android/app/debug.keystore':
                skipped.add(name)
        return skipped

    dst.mkdir()
    for name in ['android', 'assets', 'src', 'scripts', 'index.ts', 'App.tsx', 'app.json',
                 'package.json', 'package-lock.json', 'tsconfig.json', 'metro.config.js', 'babel.config.js']:
        path = src / name
        require(not path.is_symlink(), f'Недопустимая ссылка {path}')
        if path.is_dir():
            shutil.copytree(path, dst / name, ignore=guarded)
        elif path.exists():
            shutil.copyfile(path, dst / name)
    require((dst / 'index.ts').is_file(), 'Нет точки входа mobile')

    def edit(file, old, new, n=1):
        p = dst / file
        text = p.read_text()
        if text.count(old) != n:
            raise ValueError(f'Check {p} for {old!r} before building')
        p.write_text(text.replace(old, new))
    base = 'dev.p2pkanban.mobile'
    lab = base + '.lab'
    config = dst / 'app.json'
    obj = json.loads(config.read_text())
    expo = obj['expo']
    if expo['android']['package'] != base or expo['scheme'] != 'p2pkanban':
        raise ValueError('Check Expo application ID and scheme')
    expo.update(name='p2pKanban Lab', scheme='p2pkanban-lab')
    expo['android']['package'] = lab
    config.write_text(json.dumps(obj, ensure_ascii=False, indent=2)+'\n')
    edit('android/app/build.gradle', "'"+base+"'", "'"+lab+"'", 2)
    main = Path('android/app/src/main')
    edit(main/'AndroidManifest.xml', 'android:scheme="p2pkanban"', 'android:scheme="p2pkanban-lab"')
    edit(main/'res/values/strings.xml', '>p2pKanban<', '>p2pKanban Lab<')
    java = main/'java'/base.replace('.', '/')
    (dst/java/'lab').mkdir()
    for name in ['MainActivity.kt','MainApplication.kt']:
        edit(java/name, 'package '+base, 'package '+lab)
        (dst/java/name).rename(dst/java/'lab'/name)
    props='android/gradle.properties'
    edit(props, 'org.gradle.parallel=true', 'org.gradle.parallel=false')
    edit(props, 'reactNativeArchitectures=armeabi-v7a,arm64-v8a,x86,x86_64', 'reactNativeArchitectures=arm64-v8a')
    with (dst/props).open('a') as f:
        f.write('\norg.gradle.workers.max=3\nkotlin.compiler.execution.strategy=in-process\n')
    stamp = [f"EXPO_PUBLIC_PATCH_ID={info['patchId']}", f"EXPO_PUBLIC_PATCH_REVISION={info['boardRevision']}"]
    if commit:
        require(re.fullmatch('[0-9a-f]{40}', commit), 'Нужен полный SHA коммита devctl')
        info['commit'] = commit
        stamp.append(f'EXPO_PUBLIC_SOURCE_REVISION={commit}')
    (dst / '.env.production').write_text('\n'.join(stamp) + '\n')
    # P16 starts Gradle with a clean environment. Set flags inside the
    # Node process that actually invokes Expo, in this disposable copy only.
    env = dict(item.split('=', 1) for item in stamp)
    env.update(EXPO_OFFLINE='1', EXPO_NO_TELEMETRY='1')
    (dst/'lab-env.cjs').write_text('Object.assign(process.env, ' + json.dumps(env) + ');\n')
    edit('android/app/build.gradle', 'react {\n',
         'react {\n    nodeExecutableAndArgs = ["node", "--require", new File(projectRoot, "lab-env.cjs").absolutePath]\n')
    return info


def capture(argv, **kwargs):
    return subprocess.run(argv, check=True, stdout=subprocess.PIPE, text=True, **kwargs).stdout.strip()


def binary():
    tool = shutil.which(os.environ.get('RN_APK_BIN', 'rn-apk'))
    require(tool is not None, 'Установите rn-apk P16 или задайте RN_APK_BIN')
    require(capture([tool, '--version']) == 'rn-apk ' + P16, 'Ожидается rn-apk ' + P16)
    return str(Path(tool).resolve())


def progress(argv, log=None, cwd=None):
    if log is None:
        return capture(argv, cwd=cwd)
    # Bootstrap and Gradle only. Never log the signing key import.
    with tempfile.TemporaryFile(mode='w+') as output, subprocess.Popen(
            argv, stdout=output, stderr=subprocess.PIPE, cwd=cwd, text=True, errors='replace') as proc:
        for line in proc.stderr:
            sys.stderr.write(line)
            log.write(re.sub(r'(https?://)[^/\s]+@|[?][^\s]+', r'\1[redacted]', line))
            log.flush()
        if proc.wait():
            raise subprocess.CalledProcessError(proc.returncode, argv)
        output.seek(0)
        return output.read().strip()


def android_tools(tool, artifacts=None, log=None):
    argv = [tool, 'bootstrap', '--json']
    if artifacts:
        argv.extend(['--artifact-dir', artifacts])
    progress(argv, log)
    cache = Path(os.environ.get('XDG_CACHE_HOME') or Path.home()/'.cache')
    objects = cache / 'rn-apk/v1/objects/sha256'

    def payload(digest):
        return objects / digest[:2] / digest / 'payload'

    jdk = payload('d8afc263758141a66e0e3aafc321e783f7016696f4eaea067d340a269037d331') / 'jdk-17.0.19+10/bin'
    bt = payload('5d9ac77fb6ff43d9da518a337b4fcf8f9097113df531d99ccefe80ef7ce8250b') / 'android-16'
    require((jdk / 'keytool').is_file() and (bt / 'aapt2').is_file(), 'Не найдены инструменты каталога P16')
    return jdk, bt


def check_key(tool, jdk):
    actual = capture([tool, 'key', 'fingerprint', '--keytool', jdk / 'keytool', IDENTITY])
    require(actual == CERT, 'Чужой сертификат. Нужен прежний ключ p2pkanban-lab.')


def verify(tool, jdk, bt, apk, info):
    result = json.loads(capture([tool, 'verify', apk, '--java', jdk / 'java',
        '--zipalign', bt / 'zipalign', '--apksigner', bt / 'apksigner',
        '--expect-cert-sha256', CERT, '--json']))
    require(result['verifiedV2'] and result['aligned'] and result['certificateSha256'] == CERT
            and result['apkSha256'] == sha(apk), 'Неверная подпись или хеш APK')
    badging = capture([bt / 'aapt2','dump','badging',apk])
    version = f"versionCode='{info['versionCode']}' versionName='{info['versionName']}'"
    require(f"package: name='{LAB}' {version}" in badging and 'application-debuggable' not in badging
            and f"launchable-activity: name='{LAB}.MainActivity'" in badging, 'Проверьте пакет, версию и Activity')
    with zipfile.ZipFile(apk) as z:
        abis = {name.split('/')[1] for name in z.namelist() if name.startswith('lib/')}
        require(abis == {ABI} and z.getinfo('assets/index.android.bundle').file_size > 0, 'Нет ARM64 или JS bundle')
        require(info['patchId'].encode() in z.read('assets/index.android.bundle'),
                'В JS bundle нет идентификатора патча Lab')
    return result


def build(root, out, commit=None):
    tool = binary()
    require('archives' not in root.parts and not (root/'.git').exists() and not (root/'.devctl/state.json').exists(),
            'Запускайте build из развёрнутого UserTestSpace или отдельного стенда без Git')
    require(not out.is_relative_to(root) and not out.is_relative_to(ROOT)
            and not any((parent/'.devctl/state.json').exists() for parent in out.parents),
            'Каталог выпуска должен находиться вне workspace')
    with tempfile.TemporaryDirectory(prefix='p2pkanban-lab-') as temp:
        temp = Path(temp)
        src = temp / 'mobile'
        info = stage(root, src, commit)
        jdk, bt = android_tools(tool)
        check_key(tool, jdk)
        release(tool, jdk, bt, src, out, info)


def release(tool, jdk, bt, src, out, info, probe=False, log=None):
    out.mkdir(parents=True, exist_ok=True)
    argv = [tool, 'build', src, '--engine', 'compat', '--variant', 'release',
            '--abi', ABI, '--network', 'build', '--sandbox', 'standard', '--signing', 'release',
            '--identity', IDENTITY, '--expect-cert-sha256', CERT, '--json-events']
    with tempfile.TemporaryDirectory(dir=out, prefix='.pending-') as pending:
        if probe:
            progress([*argv, '--stop-after', 'probe', '--output', Path(pending)/'probe'], log, src.parent)
            print('Модель Gradle построена. Выпуск APK пропущен.')
            return
        events = progress([*argv, '--output', pending], log, src.parent)
        require(events, 'P16 не вернул событие выпуска')
        event = json.loads(events.splitlines()[-1])
        apk = Path(event['path']).resolve()
        require(event['kind'] == 'artifact' and apk.is_relative_to(Path(pending))
                and apk.parent != Path(pending) and apk.suffix == '.apk', 'Нет опубликованного APK')
        proof = verify(tool, jdk, bt, apk, info)
        require(proof['apkSha256'] == event['sha256'], 'APK изменился после выпуска')
        tag = f"p2pKanban-Lab-{info['versionCode']}-r{info['boardRevision']}-arm64"
        target = out / (tag + '-' + proof['apkSha256'][:12])
        require(not target.exists(), f'Уже выпущено: {target}')
        name = tag + '.apk'
        report = dict(info, apk=name, verification=proof, rnApk=P16, bytes=apk.stat().st_size)
        (apk.parent/'lab.json').write_text(json.dumps(report,indent=2)+'\n')
        (apk.parent/'SHA256SUMS').write_text(proof['apkSha256']+'  '+name+'\n')
        apk.rename(apk.with_name(name))
        apk.parent.rename(target)
        print(target / name)


def receipt(result, root):
    require(result.get('ok') and result.get('status') == 'applied' and not result.get('autoResetPerformed')
            and not result.get('utsError') and result.get('utsProjectDir'), 'Нет успешной квитанции devctl с UTS')
    commit = result.get('commitSha') or ''
    require(re.fullmatch('[a-f0-9]{40}', commit), 'Нет коммита devctl')
    uts = (root / result['utsProjectDir']).resolve()
    require(uts.is_relative_to((root/'UserTestSpace').resolve()) and uts.name == 'project',
            'Недопустимый путь UserTestSpace')
    return uts, commit


def install(archive, directory):
    with zipfile.ZipFile(archive) as z:
        entry = z.getinfo('bin/rn-apk')
        require(entry.file_size < 128 * 1024**2, 'Неизвестный размер CLI')
        payload = z.read(entry)
    require(hashlib.sha256(payload).hexdigest() == CLI_SHA256, 'Контрольная сумма P16 не совпала')
    target = directory / 'rn-apk'
    directory.mkdir(parents=True, exist_ok=True)
    if target.exists() or target.is_symlink():
        require(not target.is_symlink() and sha(target) == CLI_SHA256 and os.access(target,os.X_OK),
                f'Не заменяю существующую установку {target}')
    else:
        with tempfile.TemporaryDirectory(dir=directory) as tmp:
            candidate = Path(tmp)/'rn-apk'
            candidate.write_bytes(payload)
            candidate.chmod(0o755)
            require(capture([candidate,'--version']) == 'rn-apk ' + P16, 'Неверная версия CLI')
            os.link(candidate, target)
    print(target)


def import_key(keystore, password_file, prepared=None):
    for path in (keystore, password_file):
        require(path.is_file() and not path.resolve().is_relative_to(ROOT),
                'Ключ и пароль храните вне репозитория')
    if prepared:
        tool, jdk = prepared
    else:
        tool = binary()
        jdk, _ = android_tools(tool)
    cert = subprocess.run([jdk/'keytool', '-exportcert', '-storetype', 'PKCS12',
        '-keystore', keystore, '-alias', IDENTITY, '-storepass:file', password_file],
        check=True, stdout=subprocess.PIPE).stdout
    require(hashlib.sha256(cert).hexdigest() == CERT, 'Файл не содержит исходный сертификат Lab')
    env = dict(os.environ, RN_APK_IMPORT_PASSWORD=password_file.read_text().rstrip('\r\n'))
    subprocess.run([tool, 'key', 'import', IDENTITY, '--keystore', keystore.resolve(),
        '--store-type', 'pkcs12', '--alias', IDENTITY, '--password-env', 'RN_APK_IMPORT_PASSWORD'],
        env=env, check=True)
    check_key(tool, jdk)


def source_copy(root, tmp):
    if not (root/'.git').exists():
        require(not (root/'.devctl/state.json').exists(), 'Нужен Git или отдельная копия UTS')
        return root, None
    commit = capture(['git','rev-parse','HEAD'], cwd=root)
    dst = tmp / 'inputs'
    names = capture(['git','ls-files','-z','--','mobile','board/board.json','ecosystem.json'], cwd=root)
    for name in names.rstrip('\0').split('\0'):
        path = root / name
        require(path.is_file() and not path.is_symlink() and path.resolve().is_relative_to(root),
                'Проверьте файл Git: ' + name)
        (dst/name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, dst/name)
    confirm_source(root, dst, commit)
    return dst, commit


def credential(path, tmp, suffix):
    require(path.is_file() and not path.is_relative_to(ROOT) and 'archives' not in path.parts,
            'Нужен отдельный файл вне workspace и archives')
    if path.suffix.lower() != '.zip':
        return path
    with zipfile.ZipFile(path) as z:
        entries = [e for e in z.infolist() if e.filename.lower().endswith(suffix)]
        require(len(entries) == 1 and 0 < entries[0].file_size <= 1024**2,
                'В ZIP ожидается один небольшой файл ' + suffix)
        dest = tmp / ('import' + suffix)
        with dest.open('xb') as f:
            f.write(z.read(entries[0]))
        return dest


def confirm_source(root, uts, commit):
    # Compare worktree inputs, including devctl archive exclusions, before stamping a commit.
    require(capture(['git','rev-parse','HEAD'],cwd=root) == commit, 'HEAD изменился после devctl')
    paths = ['mobile', 'board/board.json', 'ecosystem.json']
    require(not capture(['git','status','--porcelain','--',*paths],cwd=root), 'Исходники изменены после devctl')
    tracked = capture(['git','ls-files','-z','--',*paths],cwd=root).rstrip('\0').split('\0')
    for name in tracked:
        path = uts / name
        require(path.is_file() and not path.is_symlink() and path.resolve().is_relative_to(uts)
                and sha(root/name) == sha(path), 'Содержимое UTS расходится с коммитом: ' + name)
    allowed = set(tracked)
    require(all(p.relative_to(uts).as_posix() in allowed for p in (uts/'mobile').rglob('*') if not p.is_dir()),
            'В каталоге UTS/mobile есть посторонние файлы')


def start(args):
    cmd = ['devctl','start','--json']
    if args.no_push:
        cmd.append('--no-push')
    if args.patch:
        cmd.extend(['--patch',args.patch])
    result = subprocess.run(cmd, cwd=ROOT, text=True, stdout=subprocess.PIPE)
    print(result.stdout, end='')
    result.check_returncode()
    require(result.stdout.strip(), 'devctl не вернул квитанцию')
    data = json.loads(result.stdout.splitlines()[-1])
    if data.get('status') == 'noop':
        return
    uts, commit = receipt(data, ROOT)
    confirm_source(ROOT, uts, commit)
    print('devctl завершён. Ошибка выпуска не откатит коммит.', flush=True)
    build(uts, args.out.expanduser().resolve(), commit)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('action', choices=['check','doctor','build','start','install','import-key'])
    parser.add_argument('--out',type=Path,default=Path.home()/'kanban-lab-dist')
    parser.add_argument('--no-push',action='store_true')
    parser.add_argument('--patch')
    parser.add_argument('--archive', type=Path)
    parser.add_argument('--keystore', type=Path)
    parser.add_argument('--password-file', type=Path)
    args = parser.parse_args()
    require(args.action == 'start' or not (args.patch or args.no_push), 'Параметры devctl допустимы только для start')
    if args.action == 'install':
        require(args.archive, 'Передайте --archive с ZIP P16')
        install(args.archive, Path.home()/'.local/bin')
    elif args.action == 'import-key':
        require(args.keystore and args.password_file, 'Нужны --keystore и --password-file')
        import_key(args.keystore, args.password_file)
    elif args.action == 'check':
        print(json.dumps(profile(ROOT)))
    elif args.action == 'doctor':
        tool = binary()
        jdk, _ = android_tools(tool)
        check_key(tool, jdk)
        print('Lab P16 OK', CERT)
    elif args.action == 'build':
        build(ROOT, args.out.expanduser().resolve())
    else:
        start(args)


if __name__ == '__main__':
    try:
        main()
    except (ValueError, KeyError, OSError, subprocess.CalledProcessError, zipfile.BadZipFile) as exc:
        sys.exit(f'Lab: {exc}')
