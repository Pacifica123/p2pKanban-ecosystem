#!/usr/bin/env python3
"""Opening gate only: compare r76 against r75 in HEAD, before commit."""
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[2]
def require(condition, message):
    if not condition:
        raise SystemExit('FAIL: ' + message)
def load(path):
    return json.loads((ROOT / path).read_text(encoding='utf-8'))
old = json.loads(subprocess.check_output(['git', 'show', 'HEAD:board/board.json'], cwd=ROOT))
new = load('board/board.json')
plan = load('docs/ecosystem/v3/plan-map.json')
require(old['origin']['boardRevision'] == 75 and new['origin']['boardRevision'] == 76, 'opening requires r75 -> r76')
require(new['origin']['lastPatchId'] == plan['openingPatch'], 'patchId mismatch')
prev, curr = old['payload'], new['payload']
col = {x['id']: x for x in curr['columns']}
labels = {x['id']: x['name'] for x in curr['labels']}
move = {x['cardId']:x for x in plan['allowedMoves']}
require(len(move) == 3, 'expected three explicit moves')
for key, rows in prev.items():
    if key == 'cardLabels':
        require(all(x in curr[key] for x in rows), 'old label relation lost')
        continue
    if not rows:
        continue
    index = {x['id']: x for x in curr[key]}
    for row in rows:
        require(row['id'] in index, f'{key}: missing {row["id"]}')
        got = dict(index[row['id']])
        if key == 'cards' and row['id'] in move:
            record = move[row['id']]
            require(col[row['columnId']]['name'] == record['before'] and col[got['columnId']]['name'] == record['after'], 'unexpected move')
            got.update(columnId=row['columnId'], position=row['position'])
        if key == 'boards':
            require(got['description'].startswith(row['description']), 'old board description lost')
            got['description'] = row['description']
        require(got == row, f'{key}: changed old row {row["id"]}')
items = plan['items']
expected = {f'{prefix}{i}' for prefix, n in [('O',4),('M',6),('I',3),('T',3),('E',2)] for i in range(1,n+1)}
require(len(items)==18 and {x['key'] for x in items}==expected, '18 distinct original requirements')
cards = {x['id']: x for x in curr['cards']}
checks = {x['id']: x for x in curr['checklists']}
entries = {x['id']: x for x in curr['checklistItems']}
addresses = set()
for item in items:
    cid = item['cardId']
    require(cid in cards, f'missing card for {item["key"]}')
    names = {labels[x['labelId']] for x in curr['cardLabels'] if x['cardId']==cid}
    require({'v3', item['category']} <= names, f'labels missing for {item["key"]}')
    iid = item.get('checklistItemId')
    if iid:
        require(iid in entries and checks[entries[iid]['checklistId']]['cardId']==cid, 'wrong checklist owner')
        require(entries[iid]['isDone'] is False, 'unaccepted item marked done')
    require(col[cards[cid]['columnId']]['name'] != 'Сделано', 'unaccepted card marked done')
    require((cid,iid) not in addresses, 'duplicate destination')
    addresses.add((cid,iid))
active = [x for x in cards.values() if col[x['columnId']]['name']=='В работе']
require(len(active)==2, 'WIP not two')
root = (ROOT / 'board/board.json').read_bytes()
paths = [x['projectBoard'] for x in load('ecosystem.json')['components'] if 'projectBoard' in x]
require(len(paths)==3 and all((ROOT / x).read_bytes()==root for x in paths), 'vendor copies differ')
for key,n in new['manifest.json']['summary']['entityCounts'].items():
    if key in curr:
        require(n==len(curr[key]), f'wrong count {key}')
print('OK: 18/18 distinct addresses; all old entities and relations preserved except 3 declared moves and additive description; WIP=2; 3 byte-identical copies')
