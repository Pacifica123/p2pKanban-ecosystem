#!/usr/bin/env python3
"""One-shot integration gate for C1, before the devctl commit. Not a recurring UTS gate."""
import hashlib
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[2]
BASE = {'mobile/src/shared/errorReport/collect.test.ts': 'ddd8600fadff073035b6b5212edae8865a2a48b705df54dc144ea908ba079413', 'board/board.json': 'ea7132c5bb575e88cd9ac064cc733fca8ec05b13c2b4bcafb298742465ae662e', 'docs/ecosystem/v3/README.md': '4ccc5f02647d3b480e1003053e2a13699639d92820a9e2f0f6e1be5a21cdf00d', 'mobile/android/app/build.gradle': '09257a00ad5004efdff1e0ae41d209b77e2fdaf38f3bcd28d7d4bd90b0aed998', 'mobile/app.json': '549b00612c1f27531417b3bf5d2e15e156fa35981aacf8b0ca7de6c2d7cb1357', 'mobile/assets/project-board.json': 'ea7132c5bb575e88cd9ac064cc733fca8ec05b13c2b4bcafb298742465ae662e', 'mobile/scripts/check-core-crud-contract.mjs': '316085a41e310836aaff5dce7e65db7d1f0bc6afdb07e8039c67d7939c031ee0', 'mobile/src/features/localFirst/useLocalBoard.ts': 'a94ce9e2fc4ecf7c35c4365296a37c48ce5f80cde9d874fca6773c44bba6bd50', 'mobile/src/features/roaming/nostrRelay.ts': '2f699d7f02b2c658341a0a0520fe421bd32c03a5a5316d443190eaa3841a4070', 'mobile/src/features/roaming/service.ts': '30cc72567b859e0cbdb7c279cd5d6226ebf43cad0b8ae106bf3a7992d7573962', 'tools/ecosystem/uts_plan.json': '776e5c33e33e1709adc1c797103d3a7bdfdd0c2297fa74a33eb1b7cfee56c9ed', 'mobile/src/features/roaming/merge.ts': 'bb83406d392c79b8f571ae9fac33c0c99a94503c9cdf2fd7d14647bb22e57ac0'}
NEW = ['docs/ecosystem/v3/c1-axes.json', 'docs/ecosystem/v3/c1-decision.md', 'docs/ecosystem/v3/c1-matrix.csv', 'docs/ecosystem/v3/c1-oracles.md', 'docs/ecosystem/v3/c2-handoff.md', 'docs/ecosystem/v3/c2-o1-abl-a18.md', 'docs/ecosystem/v3/c2-o1-android-experiment.md', 'mobile/docs/architecture/pull-trace-v1.md', 'mobile/docs/architecture/pull-trace-v1.schema.json', 'mobile/scripts/v3-profile.cjs', 'mobile/scripts/v3-pull-trace-probe.cjs', 'mobile/scripts/v3-recovery-matrix-probe.cjs', 'mobile/scripts/v3-scheduler-probe.cjs', 'mobile/src/shared/debug/pullTrace.ts', 'tools/ecosystem/check_v3_c1.py']

def git(*args):
    return subprocess.check_output(['git', *args], cwd=ROOT, stderr=subprocess.DEVNULL)

def require(ok, message):
    if not ok:
        raise SystemExit('FAIL: ' + message)

def main():
    for path, digest in BASE.items():
        require(hashlib.sha256(git('show', 'HEAD:' + path)).hexdigest() == digest,
                'base drift: ' + path + '; rebuild patch, do not bypass')
    for path in NEW:
        require(subprocess.run(['git', 'cat-file', '-e', 'HEAD:' + path], cwd=ROOT,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode != 0,
                'new path already exists in base: ' + path)
    board_path = ROOT / 'board/board.json'
    before = json.loads(git('show', 'HEAD:board/board.json'))
    after = json.loads(board_path.read_bytes())
    require(before['origin']['boardRevision'] == 76 and after['origin']['boardRevision'] == 77, 'board revision')
    require(after['origin']['lastPatchId'] == '2026-12-01-mobile-c1-pull-trace', 'patchId')
    plan = json.loads((ROOT / 'docs/ecosystem/v3/plan-map.json').read_bytes())['items']
    ids = {x['key']: x['cardId'] for x in plan}
    require(len(ids) == 18, 'plan map')
    a, b = before['payload'], after['payload']
    require(all(a[k] == b[k] for k in a if k not in ('cards', 'comments')), 'old entities changed')
    require(b['comments'][:len(a['comments'])] == a['comments'] and len(b['comments']) == len(a['comments']) + 5,
            'old comments or count')
    require(len(a['cards']) == len(b['cards']), 'cards count')
    for x, y in zip(a['cards'], b['cards']):
        require(x == y or (x['id'] in [ids['O2'], ids['O3']] and
                all(x[k] == y[k] for k in x if k not in ('columnId', 'position'))), 'unexpected card change')
    cards = {c['id']: c for c in b['cards']}
    cols = {c['id']: c['name'] for c in b['columns']}
    require(sum(cols[c['columnId']] == 'В работе' for c in b['cards']) == 2, 'WIP')
    require(cols[cards[ids['O2']]['columnId']] == 'Ждёт хоста' and cols[cards[ids['O3']]['columnId']] == 'Запланировано', 'statuses')
    require(all(x['cardId'] in cards for x in plan), 'unmapped plan')
    require(board_path.read_bytes() == (ROOT / 'mobile/assets/project-board.json').read_bytes(), 'mobile vendor mismatch')
    merge = ROOT / 'mobile/src/features/roaming/merge.ts'
    require(hashlib.sha256(merge.read_bytes()).hexdigest() == BASE['mobile/src/features/roaming/merge.ts'], 'O4 HOLD: reducer changed')
    print('OK: reconstructed base fingerprints, 18/18 plan, preserved board, WIP 2, mobile copy, unchanged reducer')

if __name__ == '__main__':
    main()
