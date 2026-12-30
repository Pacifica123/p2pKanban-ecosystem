#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
mode=${1:-all}
case "$mode" in
 A) tests=(p2_a_upgrade p2_a_producers p2_a_receiver);;
 B) tests=(p2_b_tombstones p2_b_structure);;
 C) tests=(p2_c_producer_atomic p2_c_registration p2_c_recovery_counterexample);;
 all) tests=(p2_a_upgrade p2_a_producers p2_a_receiver p2_b_tombstones p2_b_structure p2_c_producer_atomic p2_c_registration p2_c_recovery_counterexample);;
 *) echo 'usage: p2_check.sh A|B|C|all' >&2; exit 2;;
esac
suffix=$(python -c 'import secrets; print(secrets.token_hex(5))')
network="p2-net-$suffix"; pg="p2-db-$suffix"; image="p2-test:$suffix"
cleanup() { docker rm -fv "$pg" >/dev/null 2>&1 || true; docker network rm "$network" >/dev/null 2>&1 || true; docker image rm "$image" >/dev/null 2>&1 || true; }
trap cleanup EXIT
docker build -t "$image" -f deploy/bootstrap/migration-tests.Dockerfile .
docker network create "$network" >/dev/null
docker run -d --name "$pg" --network "$network" -e POSTGRES_PASSWORD=p2_disposable postgres:16-alpine >/dev/null
ready() { for _ in {1..60}; do if docker exec "$pg" pg_isready -U postgres >/dev/null 2>&1; then return; fi; sleep 1; done; return 1; }
ready
for test in "${tests[@]}"; do
 db="p2_test_${test#p2_}"
 docker exec "$pg" createdb -U postgres "$db"
 echo "=== $test ==="
 output=$(docker run --rm --network "$network" -e "P2_TEST_DATABASE_URL=postgres://postgres:p2_disposable@$pg:5432/$db" "$image" cargo test --locked --manifest-path backend/Cargo.toml --lib "$test" -- --ignored --nocapture --test-threads=1 2>&1) || { printf '%s\n' "$output"; exit 1; }
 printf '%s\n' "$output"
 grep -q '1 passed; 0 failed' <<< "$output"
 if [[ $test == p2_a_producers ]]; then
   sql='select last_seq from roaming_replica_sequences where replica_id=(select replica_id from local_node_identity)'
   before=$(docker exec "$pg" psql -U postgres -d "$db" -At -c "$sql")
   docker restart "$pg" >/dev/null; ready
   after=$(docker exec "$pg" psql -U postgres -d "$db" -At -c 'select allocate_roaming_replica_seq(replica_id) from local_node_identity')
   [[ $after == "$((before+1))" ]] || { echo 'persistent sequence FAIL'; exit 1; }
   echo 'PostgreSQL process restart: PASS'
 fi
done
printf '%s\n' 'Selected checks finished. C checks reproduce known defects; C remains HOLD.'
