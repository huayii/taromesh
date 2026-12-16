#!/usr/bin/env bash
# 为 iOS 构建 Rust 静态库（libclient.a），供 TaroMeshNE（Network Extension）链接。
#
# 由 Xcode 的 pre-build 阶段调用（自动读取 PLATFORM_NAME / CURRENT_ARCH /
# CONFIGURATION），也可以被 scripts/build.ios.sh 直接调用（显式传环境变量）。
#
# 输出固定为 <repo>/target/ios-lib/libclient.a —— Xcode 工程只链接这个路径，
# 不关心具体 triple（真机 / Intel 模拟器 / Apple Silicon 模拟器）。
#
# 环境变量：
#   PLATFORM_NAME   iphoneos | iphonesimulator（默认 iphoneos）
#   CURRENT_ARCH    arm64 | x86_64（默认 arm64）
#   CONFIGURATION   Release | Debug（默认 Release）
set -euo pipefail

SRC="$(cd "$(dirname "$0")/.." && pwd)"
cd "$SRC"

CONFIGURATION="${CONFIGURATION:-Release}"
PLATFORM="${PLATFORM_NAME:-iphoneos}"
# Xcode 的脚本阶段在 generic destination 下会把 CURRENT_ARCH 设成
# "undefined_arch"；依次回退到 ARCHS、最后用 uname -m。
ARCH="${CURRENT_ARCH:-}"
if [ -z "$ARCH" ] || [ "$ARCH" = "undefined_arch" ]; then
  ARCH="${ARCHS:-}"
fi
# ARCHS 可能带空格（"arm64 x86_64"），取第一个。
ARCH="${ARCH%% *}"
if [ -z "$ARCH" ] || [ "$ARCH" = "undefined_arch" ]; then
  ARCH="$(uname -m)"
fi

case "$PLATFORM:$ARCH" in
  iphoneos:arm64) TRIPLE="aarch64-apple-ios" ;;
  iphonesimulator:x86_64) TRIPLE="x86_64-apple-ios" ;;
  iphonesimulator:arm64) TRIPLE="aarch64-apple-ios-sim" ;;
  # Xcode 有时把模拟器的 CURRENT_ARCH 报成 arm64e（Apple Silicon）。
  iphonesimulator:arm64e) TRIPLE="aarch64-apple-ios-sim" ;;
  *)
    echo "build-ios-lib: 不支持的平台/架构组合：$PLATFORM/$ARCH" >&2
    exit 2
    ;;
esac

PROFILE_ARGS=()
PROFILE_DIR="release"
if [ "$CONFIGURATION" = "Debug" ]; then
  PROFILE_ARGS=()
  PROFILE_DIR="debug"
else
  PROFILE_ARGS=(--release)
fi

echo "build-ios-lib: target=$TRIPLE profile=$PROFILE_DIR"

# 从 Xcode 调用时，Xcode 会注入 SDKROOT/ARCHS/PLATFORM_NAME 等变量，使
# cargo/cc 的指纹与命令行构建不同，导致“脚本构建 → Xcode 构建 → 脚本构建”
# 每次都全量重编（实测多花 10+ 分钟）。这些值已经读进上面的变量，清掉后再
# cargo，保持两条路径共享同一份 target 缓存。
unset SDKROOT MACOSX_DEPLOYMENT_TARGET ARCHS \
  VALID_ARCHS ARCHS_STANDARD CARGO_TARGET_DIR CARGO_BUILD_TARGET RUSTFLAGS \
  PLATFORM_NAME EFFECTIVE_PLATFORM_NAME

# 关键：**不能**清掉 IPHONEOS_DEPLOYMENT_TARGET。清掉后 cc 会按 iOS 10.0
# 链接，而 aws-lc/ring 的 C 对象用当前 SDK(18.x) 编译，会引用 iOS 13+ 才有
# 的 __chkstk_darwin，导致真机(arm64)链接报 Undefined symbols 而失败。
# 这里固定成工程一致的 iOS 15.0（与 ios/xcode-ios/project.yml 的
# deploymentTarget 对齐），两条构建路径得到一致的库。
export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-15.0}"

if ! rustup target list --installed 2>/dev/null | grep -qx "$TRIPLE"; then
  echo "build-ios-lib: 安装 Rust target $TRIPLE"
  rustup target add "$TRIPLE"
fi

# macOS 自带 bash 3.2：set -u 下空数组 "${arr[@]}" 会报 unbound variable，
# Debug 构建（无 --release）必须用 `${arr[@]+"${arr[@]}"}` 的兼容写法。
cargo build -p client --lib ${PROFILE_ARGS[@]+"${PROFILE_ARGS[@]}"} --target "$TRIPLE"

mkdir -p "$SRC/target/ios-lib"
cp "$SRC/target/$TRIPLE/$PROFILE_DIR/libclient.a" "$SRC/target/ios-lib/libclient.a"
ls -lh "$SRC/target/ios-lib/libclient.a"
