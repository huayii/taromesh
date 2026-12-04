#!/usr/bin/env bash
# 本地复刻 CI（Linux/macOS）：fmt + check + test（无 DISPLAY 时自动 xvfb-run）。
set -euo pipefail
cd "$(dirname "$0")/.."

export CARGO_TERM_COLOR=never

# 版本号单一真源：CI 里拦截漂移（缺 node 视为失败——CI 必须带 node）。
node scripts/sync-version.mjs --check

cargo fmt --all --check
cargo check --workspace --all-targets
# `server` feature（clientd / 内嵌 TURN）默认不编进来：单独 check/test，
# 覆盖 relay-only 的 TURN 数据面回归（embedded_turn_relay_only_*）。
cargo check -p client --features server --all-targets

if [[ -z "${DISPLAY:-}" ]] && command -v xvfb-run >/dev/null 2>&1; then
    xvfb-run -a cargo test --workspace
else
    cargo test --workspace
fi
cargo test -p client --features server

echo "CI passed."
