#!/usr/bin/env python3
from __future__ import annotations

import json

from contract_files import read, require


def main() -> None:
    version = read("VERSION").strip()
    frontend = json.loads(read("frontend/package.json"))
    if frontend.get("version") != version:  # с 2.1.0 проверяется согласованность, а не номер 1.0.0
        raise SystemExit("FAIL: VERSION and frontend/package.json versions are not aligned")

    require(
        "backend/migrations/0011_account_workflow_and_accent_customization.sql",
        "checklist_item_submit_mode",
        "card_details_mode",
        "'accent'",
    )
    require(
        "backend/src/modules/appearance/service.rs",
        "CHECKLIST_ITEM_SUBMIT_MODES",
        "CARD_DETAILS_MODES",
        '"none" | "accent"',
        "accentColor must be a #RRGGBB color",
    )
    require(
        "frontend/src/features/cards/components/CardDetailsDrawer.tsx",
        "shouldSubmitChecklistItem",
        "drawer--",
        "cardDetailsMode",
    )
    require(
        "frontend/src/shared/appearance/theme.ts",
        "getBoardAccentColor",
        "getAccentPalette",
        "--board-info-scrim",
        "backgroundImage",
    )
    require(
        "frontend/src/features/appearance/pages/BoardAppearancePage.tsx",
        "Акцентный цвет",
        "От акцента",
        "Wallpaper при смене акцента сохраняется",
    )
    require(
        "docs/api/openapi.yaml",
        "checklistItemSubmitMode:",
        "cardDetailsMode:",
        "- accent",
    )
    print("OK: account workflow modes, accent palette, wallpaper overlay and card dialog are aligned")


if __name__ == "__main__":
    main()
