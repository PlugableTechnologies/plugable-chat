#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
bin="$1"
model=mlx-qwen3.5-4b
suites=$(python3 scripts/ci/release_plan.py plan --json | python3 -c 'import json,sys;print(" ".join(json.load(sys.stdin)["run"]["mac"]))')
for suite in $suites; do
  case "$suite" in
    mcp) node scripts/ci/desktop-mlx-mcp.mjs "$bin" ;;
    endurance) node scripts/ci/desktop-endurance.mjs "$bin" "$model" "$(shasum -a 256 "$bin" | cut -d' ' -f1)" ;;
    *) node scripts/ci/desktop-journeys.mjs "$bin" "$suite" "$model" ;;
  esac
done
