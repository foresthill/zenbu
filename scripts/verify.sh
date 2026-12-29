#!/bin/bash
# The definition of "it works". Used by people, Claude and CI alike.
#   scripts/verify.sh          engine: tests, lint, truth check against find(1), speed
#   scripts/verify.sh --ui     also drive the page in a browser (needs node + playwright)
set -euo pipefail
cd "$(dirname "$0")/.."

cargo clippy -q --release --all-targets -- -D warnings
cargo test -q --release
cargo build -q --release

# Accuracy: on a real tree the index must list exactly what find(1) lists.
tree=${ZENBU_VERIFY_TREE:-/usr/share}
diff <(target/release/zenbu list "$tree" | LC_ALL=C sort) <(find "$(cd "$tree" && pwd -P)" | LC_ALL=C sort) \
  && echo "accuracy: identical to find on $tree ($(find "$tree/" | wc -l | tr -d ' ') entries)"

# Speed: 1,000,000 entries. The target is 50 ms; the limit leaves room for slow CI machines.
ZENBU_BENCH_MAX_MS=${ZENBU_BENCH_MAX_MS:-400} target/release/zenbu bench

if [ "${1:-}" = --ui ]; then node scripts/ui-check.mjs; fi
echo "verify: all good"
