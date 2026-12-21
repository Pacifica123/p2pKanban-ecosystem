#!/bin/sh
set -eu

cargo fmt --all -- --check
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --all-targets
cargo build --locked --release

for schema in assets/schemas/*.schema.json; do
  jq -e . "$schema" >/dev/null
done

if rg -n '"/usr/bin|"/bin/(java|node|gradle|aapt2)' crates --glob '*.rs'; then
  echo "undeclared host executable reference found" >&2
  exit 1
fi

bash -n scripts/fetch-p15.sh
bash -n scripts/usertest-acceptance.sh
sh scripts/usertest-acceptance.sh --help >/dev/null
sh scripts/documentation-gate.sh
bash scripts/release-contract-gate.sh
