"""One-time opening gate. Run before committing r103 while HEAD is r102."""
from collections import Counter
import json
from pathlib import Path
import subprocess

import project_board
import uts

ROOT = Path(__file__).resolve().parents[2]


def require(value, message):
    if not value:
        raise SystemExit("FAIL v4: " + message)


def read(path):
    return json.loads((ROOT / path).read_bytes())


def index(rows):
    by_id = {r["id"]: r for r in rows}
    require(len(by_id) == len(rows), "повтор UUID")
    return by_id


def main():
    before = json.loads(subprocess.check_output(["git", "show", "HEAD:board/board.json"], cwd=ROOT))
    after = read("board/board.json")
    transfer = read("board/v4-transfer.json")
    require(before["origin"]["boardRevision"] == transfer["sourceRevision"] == 102 and
            after["origin"]["boardRevision"] == transfer["revision"] == 103, "нужен переход r102 → r103")
    patch = "2026-12-29-ecosystem-v4-open"
    require(transfer["openingPatch"] == after["origin"]["lastPatchId"] == patch, "patchId")
    prev, curr = before["payload"], after["payload"]
    for key, n in after["manifest.json"]["summary"]["entityCounts"].items():
        require(len(curr.get(key, [])) == n, "счётчик " + key)
    for key in ("checklists", "checklistItems", "labels", "columns"):
        require(index(prev[key]).items() <= index(curr[key]).items(), "изменены прежние " + key)
    old, cards = index(prev["cards"]), index(curr["cards"])
    lists, items = index(curr["checklists"]), index(curr["checklistItems"])
    cols = {r["id"]: r["name"] for r in curr["columns"]}
    labels = {r["id"]: r["name"] for r in curr["labels"]}
    mapped = transfer["sources"]
    keep = {l["cardId"] for l in prev["checklists"]}
    keep.update(k for k, c in old.items() if c["title"] in
                ("Выбрать лицензию проекта", "v3: открытие сессии и перенос плана"))
    require(set(old) - keep == set(mapped) == set(old) - set(cards) and len(mapped) == 93, "охват")
    for key in keep:
        row = dict(cards[key])
        if row["title"].startswith("Два учебника:"):
            require(cols[row["columnId"]] == "Отложено" and
                    row["description"].startswith(old[key]["description"]), "учебники")
            for name in ("columnId", "position", "description"):
                row[name] = old[key][name]
        require(row == old[key], "сохранённая карточка " + key)
    require(all(e in curr["cardLabels"] for e in prev["cardLabels"] if e["cardId"] in keep), "метки")
    targets = set(cards) - set(old)
    counts = {"мелкие баги": (17, 10, 5), "глобалка": (44, 26, 0), "полезности": (32, 6, 5)}
    require(len(targets) == 3 and {cards[k]["title"] for k in targets} == set(counts), "категории")
    for k in targets:
        card = cards[k]
        require(cols[card["columnId"]] == "Запланировано" and any(
            e["cardId"] == k and labels[e["labelId"]] == "v4" for e in curr["cardLabels"]), card["title"])
        rows = [i for i in items.values() if lists[i["checklistId"]]["cardId"] == k]
        n = sum(i["id"] in mapped for i in rows)
        require((n, len(rows) - n, sum(i["isDone"] for i in rows)) == counts[card["title"]], card["title"])
    require(len(items) == 347 and len(lists) == 64, "число пунктов или списков")
    for k, entry in mapped.items():
        require(entry["card"] == old[k] and entry["targetCardId"] in targets, k)
        require(items[k]["checklistId"] == entry["checklistId"] and
                lists[entry["checklistId"]]["cardId"] == entry["targetCardId"], k)
        require(items[k]["isDone"] == (cols[old[k]["columnId"]] == "Сделано"), "отметка " + k)
        require("[" + entry["code"] + "] " in items[k]["title"], "код " + k)
        for group, field, key in (("cardLabels", "labelIds", "labelId"), ("comments", "commentIds", "id")):
            require(entry[field] == [r[key] for r in prev[group] if r["cardId"] == k], group + k)
    comments = index(curr["comments"])
    for row in prev["comments"]:
        entry = mapped.get(row["cardId"])
        expected = dict(row)
        if entry:
            expected.update(cardId=entry["targetCardId"], body="[" + entry["code"] + "] " + row["body"])
        require(comments[row["id"]] == expected, "комментарий " + row["id"])
    require(targets <= {r["cardId"] for r in comments.values() if r["body"].startswith("patch " + patch)},
            "комментарии открытия")
    plan = read("docs/ecosystem/v3/plan-map.json")["items"]
    require(len(plan) == len(transfer["planV3"]) == 18, "план v3")
    for task in plan:
        addr = transfer["planV3"][task["key"]]
        key = task.get("checklistItemId", task["cardId"])
        require(addr["checklistItemId"] == key and
                lists[items[key]["checklistId"]]["cardId"] == addr["cardId"], task["key"])
    config = read("tools/ecosystem/uts_plan.json")
    directions = {d["id"] for d in config["directions"]}
    expected = Counter()
    for k, card in old.items():
        if cols[card["columnId"]] == config["boardColumn"] and not card.get("archivedAt"):
            owners = [labels[e["labelId"]] for e in prev["cardLabels"] if e["cardId"] == k]
            owners = ["ecosystem" if o == "экосистема" else o for o in owners]
            for owner in [o for o in owners if o in directions] or ["ecosystem"]:
                expected[k, owner] += 1
    checks = uts.board_cards(ROOT, config["boardColumn"], directions)
    require(Counter((c.card["cardId"], c.direction) for c in checks) == expected, "приёмка UTS")
    require(len(checks) == 74 and len({c.id for c in checks}) == 52, "число проверок UTS")
    copies = project_board.copies()
    require(len(copies) == 5 and all(p.read_bytes() == project_board.BOARD.read_bytes()
                                     for p in copies.values()), "копии доски")
    print("PASS v4 r102 → r103, 93 transfers, 42 new items, 233 preserved comments, UTS 52/74, 5 copies")


if __name__ == "__main__":
    main()
