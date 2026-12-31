#!/usr/bin/env bash
# Offline candidate checks. Never pushes, calls GitHub, or starts live adapters.
set -euo pipefail
cd "$(dirname "$0")/.."
python="${PYTHON:-python3}"
export CARGO_NET_OFFLINE=true
"$python" tools/review.py
"$python" tools/bundle_js.py --check
"$python" tools/platforms.py
"$python" tools/upstream.py
"$python" tools/sources.py
"$python" tools/test_audit.py
"$python" tools/test_draft.py
"$python" tools/desktop_deps.py
"$python" tools/desktop_notices.py --all-modes
if [[ "${1:-}" == --no-loopback ]]; then
  echo 'Skipping the local socket test only'
  cargo test --offline --locked --workspace --lib --bins --test sandbox -- --skip playback_reuses_first_chunk_and_preserves_probe_checks
else
  cargo test --offline --locked --workspace --lib --bins --test sandbox
fi
for mode in bili-metadata bili; do
  cargo test --offline --locked -p lx-service --lib --features "$mode" shell_tests
done
cargo test --offline --locked -p lx-service --lib --features bili-metadata unrecognized_url_does_not_fall_back_to_search
cargo test --offline --locked -p lx-service --test metadata_https --no-run
