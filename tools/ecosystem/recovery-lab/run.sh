#!/usr/bin/env bash
# Run only inside a disposable UTS copy, with mobile dependencies installed.
set -euo pipefail
cd "$(dirname "$0")/../../.."
root=$PWD
[ "${RECOVERY_LAB:-}" = disposable ] || { echo "Use a disposable lab, set RECOVERY_LAB=disposable"; exit 2; }
for cmd in node cargo postgres initdb pg_ctl; do command -v "$cmd" >/dev/null; done
[ -x mobile/node_modules/.bin/jest ]
tmp=$(mktemp -d)
export PGDATA="$tmp/db" LAB_CASE="$tmp/case.json" LAB_RESULT="$tmp/result.json"
export P2_TEST_DATABASE_URL=postgres://postgres@127.0.0.1:57422/p2_test_recovery
export LAB_MOBILE=$(cd mobile && node -e "console.log(require('nostr-tools/pure').getPublicKey(new Uint8Array(32).fill(2)))")
cleanup() {
  if [ -n "${relay:-}" ]; then kill "$relay" 2>/dev/null || true; fi
  if [ -e "$PGDATA/postmaster.pid" ]; then pg_ctl -m fast stop; fi
  rm -rf "$tmp"
}
trap cleanup EXIT
initdb -U postgres -A trust --no-locale -E UTF8 >/dev/null
echo 'create database p2_test_recovery;' | postgres --single -D "$PGDATA" postgres >"$tmp/setup" 2>&1
pg_ctl -l "$tmp/log" -o "-h 127.0.0.1 -p 57422 -k ''" start
(cd mobile; exec node "$root/tools/ecosystem/recovery-lab/relay.cjs") &
relay=$!
sleep 1
kill -0 "$relay"
run_web() {
  (cd web/backend; cargo test --locked --lib "$1" -- --ignored --nocapture)
}
run_mobile() {
  (cd mobile; node_modules/.bin/jest --runInBand recovery.lab -t "$1")
}
case "${LAB_SCENARIO:-normal}" in
  shutdown|quorum|mixed)
    run_web dot_short_publish
    run_mobile dot-short-old
    run_web dot_short_republish
    run_mobile dot-short-new
    exit 0 ;;
  normal) ;;
  *) echo "Unknown LAB_SCENARIO"; exit 2 ;;
esac
run_web recovery_send
test -s "$LAB_CASE"
run_mobile cached
test -s "$LAB_CASE.mobile"
run_web recovery_return
test -s "$LAB_RESULT"
run_mobile compare
