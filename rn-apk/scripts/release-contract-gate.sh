#!/bin/sh
set -eu

required='assets/schemas/launcher-release-v1.schema.json
assets/schemas/launcher-trust-v1.schema.json
assets/schemas/catalog-trust-v2.schema.json
assets/schemas/trust-rotation-v1.schema.json
assets/schemas/release-budgets-v1.schema.json
assets/schemas/release-measurements-v1.schema.json
assets/schemas/build-record-v1.schema.json'

printf '%s\n' "$required" | while IFS= read -r path; do
  test -s "$path"
  jq -e . "$path" >/dev/null
done

cargo test --locked -p rn-apk-release -p rn-apk-shell -p rn-apk-kit

help=$(cargo run --locked --quiet -p rn-apk-cli -- --help)
printf '%s\n' "$help" | grep -q 'release'
printf '%s\n' "$help" | grep -q 'explain'
printf '%s\n' "$help" | grep -q 'kit'
