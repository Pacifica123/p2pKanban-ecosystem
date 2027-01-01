"""Offline devctl guard, no npm, Gradle, key access or writes to project."""
import json
import subprocess
from pathlib import Path
import tempfile
import tomllib
import unittest
from unittest.mock import patch
from zipfile import ZipFile

import lab

ROOT = lab.ROOT


class TestLab(unittest.TestCase):
    def test_upstream(self):
        pin = lab.read(Path(__file__).with_name('rn-apk-p16.json'))
        for name, digest in pin['sha256'].items():
            self.assertEqual(lab.sha(ROOT / 'rn-apk' / name), digest, name)
        cargo = tomllib.loads((ROOT/'rn-apk/Cargo.toml').read_text())
        self.assertEqual(cargo['workspace']['package']['version'], lab.P16)
        self.assertEqual(lab.read(ROOT/'launcher/assets/ecosystem.json'), lab.read(ROOT/'ecosystem.json'))

    def test_stage(self):
        with tempfile.TemporaryDirectory() as tmp:
            dst = Path(tmp)/'mobile'
            meta = lab.stage(ROOT, dst, 'a'*40)
            self.assertEqual(lab.read(dst/'app.json')['expo']['android']['package'], lab.LAB)
            self.assertIn(f"applicationId '{lab.LAB}'", (dst/'android/app/build.gradle').read_text())
            self.assertIn('p2pkanban-lab', (dst/'android/app/src/main/AndroidManifest.xml').read_text())
            self.assertIn(meta['patchId'], (dst/'.env.production').read_text())
            self.assertIn('a'*40, (dst/'.env.production').read_text())
            self.assertEqual(lab.read(ROOT/'mobile/app.json')['expo']['android']['package'],'dev.p2pkanban.mobile')
            self.assertIn('EXPO_NO_TELEMETRY', (dst/'lab-env.cjs').read_text())
            self.assertIn(meta['patchId'], (dst/'lab-env.cjs').read_text())
            self.assertIn('lab-env.cjs', (dst/'android/app/build.gradle').read_text())
            self.assertFalse((dst/'node_modules').exists())
            self.assertFalse(list(dst.rglob('*.p12')))

    def test_shell_syntax(self):
        # bash -n alone would not parse the Python heredoc.
        source = (ROOT/'build.sh').read_text()
        compile(source.split("<<'PY'\n", 1)[1].rsplit('\nPY', 1)[0], 'build.sh', 'exec')

    def test_separate_import_archives(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            archive = directory/'fixture.zip'
            with ZipFile(archive, 'w') as stream:
                stream.writestr('../outside.p12', b'test')
                stream.writestr('ignored.json', b'{}')
            output = lab.credential(archive, directory, '.p12')
            self.assertEqual(output, directory/'import.p12')
            self.assertEqual(output.read_bytes(), b'test')
            with ZipFile(archive, 'w') as stream:
                for name in ['a.txt','b.txt']:
                    stream.writestr(name, 'fixture')
            with self.assertRaises(ValueError):
                lab.credential(archive, directory, '.txt')

    def test_release_modes(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(lab, 'progress') as progress:
            base = Path(tmp)
            out = base/'dist'
            args = ('rn-apk', base, base, base/'src', out, lab.profile(ROOT))
            lab.release(*args, probe=True)
            cmd = progress.call_args.args[0]
            self.assertEqual(cmd[cmd.index('--stop-after')+1], 'probe')
            self.assertEqual(cmd[cmd.index('--identity')+1], lab.IDENTITY)
            self.assertEqual(cmd[cmd.index('--expect-cert-sha256')+1], lab.CERT)
            progress.side_effect = subprocess.CalledProcessError(13, ['rn-apk'])
            with self.assertRaises(subprocess.CalledProcessError):
                lab.release(*args)
            self.assertNotIn('--stop-after', progress.call_args.args[0])
            self.assertFalse(list(out.iterdir()))

    def test_receipt(self):
        ok = dict(status='applied', ok=True, commitSha='1'*40, utsProjectDir='UserTestSpace/current/project')
        self.assertEqual(lab.receipt(ok,ROOT)[1], '1'*40)
        for override in [dict(status='noop'),dict(commitSha=None),dict(autoResetPerformed=True),
                         dict(utsError='failed'),dict(utsProjectDir='archives/other/project')]:
            with self.assertRaises(ValueError):
                lab.receipt({**ok,**override},ROOT)

    def test_signature_pin(self):
        with patch.object(lab, 'capture', return_value='0'*64), self.assertRaises(ValueError):
            lab.check_key('unused', Path('.'))

    def test_install_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            archive = Path(tmp)/'untrusted.zip'
            with ZipFile(archive,'w') as stream:
                stream.writestr('bin/rn-apk', 'wrong')
            with self.assertRaises(ValueError):
                lab.install(archive, Path(tmp)/'bin')
            self.assertFalse((Path(tmp)/'bin/rn-apk').exists())


if __name__ == '__main__':
    unittest.main()
