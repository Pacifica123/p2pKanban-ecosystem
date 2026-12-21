#!/bin/sh
set -eu

files='README.md
DELIVERY.md
assets/gradle-probe/agp8/README.md
docs/ACCEPTANCE.md
docs/CATALOG_FORMAT.md
docs/HANDOFF.md
docs/OPERATIONS.md
docs/P1-P5_IMPLEMENTATION.md
docs/P6-P10_IMPLEMENTATION.md
docs/P11-P13_IMPLEMENTATION.md
docs/P14_BOOTSTRAP.md
docs/P14_TEST_REPORT.md
docs/P15_DOWNLOADS.md
docs/P16_QUICKSTART.md
docs/TEST_REPORT.md
docs/USERTEST_ACCEPTANCE.md'

printf '%s\n' "$files" | while IFS= read -r path; do
  test -s "$path"
  rg -q '[А-Яа-яЁё]' "$path"
done

if rg -n \
  'Delivery contents|Acceptance matrix|Operator guide|UserTestSpace acceptance runner|P1–P13 verification report|node = "22\.11\.0"|jdk = "17\.0\.13\+11"|compile_sdk = 35|build_tools = "35\.0\.0"' \
  README.md DELIVERY.md docs assets/gradle-probe/agp8/README.md rn-apk.toml.example; then
  echo 'обнаружена устаревшая/нерусифицированная документация' >&2
  exit 1
fi

rg -q -- '--artifact-dir' README.md docs/P14_BOOTSTRAP.md docs/USERTEST_ACCEPTANCE.md
rg -q -- 'sudo' README.md docs/USERTEST_ACCEPTANCE.md docs/OPERATIONS.md
rg -q -- '22\.23\.1' README.md docs/P14_BOOTSTRAP.md rn-apk.toml.example
rg -q -- 'compile_sdk = 36' rn-apk.toml.example
