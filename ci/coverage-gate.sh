#!/usr/bin/env bash
set -euo pipefail

BASELINE=${COVERAGE_BASELINE:-70}
echo "Running coverage gate (baseline: ${BASELINE}%)"
cargo llvm-cov nextest \
    --locked \
    --profile ci \
    -E 'not test(uptime_provider_executes)' \
    --fail-under-lines "${BASELINE}" \
    --summary-only
