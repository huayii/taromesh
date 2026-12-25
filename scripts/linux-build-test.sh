#!/usr/bin/env bash
# TaroMesh Linux 构建 + 测试（由 Windows 的 scripts/build-linux.ps1 调用）。
#
# 环境变量：
#   CARGO_TARGET_DIR  可选，复用已有依赖缓存（例如 ~/taromesh-linux/target）
#   SKIP_BUILD=1      跳过 release 构建
#   SKIP_TESTS=1      跳过测试
#   TEST_THREADS=4    测试并发（默认 4）
set -uo pipefail

cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TERM_COLOR=never

echo "== 工作目录: $(pwd)"
echo "== rustc: $(rustc --version 2>/dev/null || echo 未找到)"
echo "== cargo: $(cargo --version 2>/dev/null || echo 未找到)"
if [[ -n "${CARGO_TARGET_DIR:-}" ]]; then
  echo "== CARGO_TARGET_DIR: $CARGO_TARGET_DIR"
fi

failed=0
if [[ "${SKIP_BUILD:-0}" != "1" ]]; then
  echo
  echo "== [1/6] cargo build --release --workspace"
  if ! cargo build --release --workspace; then
    echo "== release 构建失败" >&2
    exit 1
  fi
fi

if [[ "${SKIP_TESTS:-0}" != "1" ]]; then
  echo
  echo "== [2/6] cargo test --workspace --no-fail-fast"
  # RDP 的 display 测试需要 X11；远程构建机通常没有 DISPLAY。
  if [[ -n "${DISPLAY:-}" ]]; then
    if ! cargo test --workspace --no-fail-fast -- --test-threads="${TEST_THREADS:-4}"; then
      failed=1
    fi
  elif command -v xvfb-run >/dev/null 2>&1; then
    if ! xvfb-run -a -s "-screen 0 1280x720x24" \
      cargo test --workspace --no-fail-fast -- --test-threads="${TEST_THREADS:-4}"; then
      failed=1
    fi
  else
    echo "== 缺少 DISPLAY 和 xvfb-run，无法运行 RDP display 测试" >&2
    failed=1
  fi

  echo
  echo "== [3/6] cargo test -p client --features server"
  # HTTP/HTTPS 泛域名、TURN 与 443 SNI 分流的单测只在 server feature 下编译。
  if ! cargo test -p client --features server -- --test-threads="${TEST_THREADS:-4}"; then
    failed=1
  fi
fi

if [[ "${SKIP_TESTS:-0}" != "1" || "${SKIP_BUILD:-0}" != "1" ]]; then
  echo
  echo "== [4/6] cargo build --release -p client --bin rdp-probe"
  if ! cargo build --release -p client --bin rdp-probe; then
    echo "== rdp-probe 构建失败" >&2
    exit 1
  fi

  echo
  echo "== [5/6] cargo build --release -p client --features server --bin clientd"
  if ! cargo build --release -p client --features server --bin clientd; then
    echo "clientd 构建失败" >&2
    exit 1
  fi

  # 桌面自动更新器必须带 update feature；`--workspace` 虽会产出同名二进制，
  # 但默认没开 update，check 会直接报“Auto-update is not enabled”。
  echo
  echo "== [6/6] cargo build --release -p client --features update --bin taromesh-updater"
  if ! cargo build --release -p client --features update --bin taromesh-updater; then
    echo "== taromesh-updater 构建失败" >&2
    exit 1
  fi
fi

echo
if [[ "$failed" -eq 0 ]]; then
  echo "== Linux 构建/测试完成：全部通过"
else
  echo "== Linux 测试存在失败，请查看上方输出" >&2
fi
exit "$failed"
