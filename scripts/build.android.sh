#!/usr/bin/env bash
# Android 一键构建（在装有 Android SDK/NDK + JDK17 的 Linux/macOS 上执行）。
#
# 步骤（任何一步失败立即非零退出）：
#   1. 检查工具链（cargo-ndk / rust target / NDK / JDK / gradle wrapper）；
#   2. 生成 assets（config.ini + dev-ca.crt）；
#   3. cargo ndk 交叉编译 libclient.so（arm64-v8a 必选，x86_64 供模拟器）；
#   4. 拷进 app/src/main/jniLibs/<abi>/；
#   5. ./gradlew assemble<Debug|Release> 出 APK；
#   6. 产物复制到 artifacts/android/<stamp>/。
#
# 用法：
#   bash scripts/build.android.sh                # release APK
#   bash scripts/build.android.sh --debug
#   bash scripts/build.android.sh --check-only   # 只检查工具链
#   bash scripts/build.android.sh --skip-tests   # 跳过 Rust workspace 测试
#
# 环境变量（都有默认值，可覆盖）：
#   ANDROID_HOME      默认 $HOME/android-sdk
#   ANDROID_NDK_HOME  默认 $ANDROID_HOME/ndk/27.2.12479018
#   JAVA_HOME         默认 $HOME/opt/jdk17
#   TAROMESH_SIGNAL_URL 写进 config.ini 的信令地址
set -euo pipefail

SRC="$(cd "$(dirname "$0")/.." && pwd)"

# 版本号单一真源：同步到 gradle 等清单（node 缺失时告警，不阻断纯 Rust 构建）。
if command -v node >/dev/null 2>&1; then
  node "$SRC/scripts/sync-version.mjs"
else
  echo "警告: 未找到 node，跳过版本号同步（gradle 版本可能漂移）" >&2
fi

MODE="release"
CHECK_ONLY=0
SKIP_TESTS=0
SKIP_GRADLE=0

while [ $# -gt 0 ]; do
  case "$1" in
    --release) MODE="release" ;;
    --debug) MODE="debug" ;;
    --check-only) CHECK_ONLY=1 ;;
    --skip-tests) SKIP_TESTS=1 ;;
    --skip-gradle) SKIP_GRADLE=1 ;;
    -h|--help)
      sed -n '2,30p' "$0"
      exit 0
      ;;
    *)
      echo "未知参数：$1" >&2
      exit 2
      ;;
  esac
  shift
done

export ANDROID_HOME="${ANDROID_HOME:-$HOME/android-sdk}"
export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$ANDROID_HOME/ndk/27.2.12479018}"
export JAVA_HOME="${JAVA_HOME:-$HOME/opt/jdk17}"
export PATH="$HOME/.cargo/bin:$JAVA_HOME/bin:$PATH"

fail() {
  echo "" >&2
  echo "构建失败：$*" >&2
  exit 1
}

section() {
  echo ""
  echo "== $* =="
}

section "环境检查"
command -v cargo >/dev/null || fail "缺少 cargo"
command -v cargo-ndk >/dev/null || fail "缺少 cargo-ndk（cargo install cargo-ndk --locked）"
command -v "$JAVA_HOME/bin/java" >/dev/null || fail "缺少 JDK17（JAVA_HOME=$JAVA_HOME）"
[ -d "$ANDROID_NDK_HOME" ] || fail "缺少 NDK：$ANDROID_NDK_HOME"
[ -d "$ANDROID_HOME/platforms/android-35" ] || fail "缺少 platforms;android-35（ANDROID_HOME=$ANDROID_HOME）"
[ -d "$ANDROID_HOME/build-tools/35.0.0" ] || fail "缺少 build-tools;35.0.0"
rustc --print target-list | grep -qx "aarch64-linux-android" || fail "rustc 不认识 Android target"
rustup target list --installed | grep -qx "aarch64-linux-android" \
  || fail "缺少 rust target：rustup target add aarch64-linux-android x86_64-linux-android"
rustup target list --installed | grep -qx "x86_64-linux-android" \
  || fail "缺少 rust target：rustup target add x86_64-linux-android"
if [ "$CHECK_ONLY" -eq 1 ]; then
  "$JAVA_HOME/bin/java" -version 2>&1 | head -1
  cargo ndk --version
  echo "工具链检查通过。"
  exit 0
fi

section "生成 assets（config.ini / CA）"
bash "$SRC/scripts/prepare-android-resources.sh"

# Gradle 需要 local.properties 里的 sdk.dir（不入库）。
echo "sdk.dir=$ANDROID_HOME" > "$SRC/android/local.properties"

section "交叉编译 Rust 核心（libclient.so）"
CARGO_FLAGS=()
if [ "$MODE" = "release" ]; then
  CARGO_FLAGS+=(--release)
fi
(cd "$SRC" && cargo ndk -t arm64-v8a -t x86_64 --platform 26 build -p client --lib "${CARGO_FLAGS[@]}")

PROFILE_DIR="debug"
if [ "$MODE" = "release" ]; then
  PROFILE_DIR="release"
fi
while read -r target_abi triple; do
  [ -n "$target_abi" ] || continue
  so="$SRC/target/$triple/$PROFILE_DIR/libclient.so"
  [ -f "$so" ] || fail "缺少产物：$so"
  dst="$SRC/android/app/src/main/jniLibs/$target_abi"
  mkdir -p "$dst"
  cp "$so" "$dst/libclient.so"
  echo "  $target_abi/libclient.so  $(du -h "$so" | cut -f1)"
done <<'EOF'
arm64-v8a aarch64-linux-android
x86_64 x86_64-linux-android
EOF

if [ "$SKIP_GRADLE" -eq 0 ]; then
  section "Gradle 打包"
  GRADLE_TASK="assembleRelease"
  TEST_TASK="testReleaseUnitTest"
  if [ "$MODE" = "debug" ]; then
    GRADLE_TASK="assembleDebug"
    TEST_TASK="testDebugUnitTest"
  fi
  # 优先用构建机上已装的同版本 Gradle（国内直连 services.gradle.org 很慢）；
  # 没有时才退回 wrapper（会下载 distribution，版本由 wrapper.properties 固定）。
  if [ -n "${GRADLE_BIN:-}" ]; then
    GRADLE_CMD=("$GRADLE_BIN")
  elif [ -x "$HOME/opt/gradle-8.9/bin/gradle" ]; then
    GRADLE_CMD=("$HOME/opt/gradle-8.9/bin/gradle")
  elif [ -x "$SRC/android/gradlew" ]; then
    GRADLE_CMD=("$SRC/android/gradlew")
  else
    fail "缺少 Gradle：安装 8.9（GRADLE_BIN）或执行 scripts/gen-android-wrapper.sh"
  fi
  # 单元测试（config 改写规则等纯 JVM 逻辑）随构建一起跑。
  "${GRADLE_CMD[@]}" -p "$SRC/android" "$GRADLE_TASK" "$TEST_TASK"

  section "收集产物"
  STAMP="$(date +%Y%m%d-%H%M%S)"
  OUT="${TAROMESH_ARTIFACT_DIR:-$SRC/artifacts/android/$STAMP}"
  mkdir -p "$OUT"
  find "$SRC/android/app/build/outputs/apk" -name "*.apk" -exec cp {} "$OUT/" \;
  find "$SRC/android/app/build/outputs/mapping" -name "mapping.txt" -exec cp {} "$OUT/" \; 2>/dev/null || true
  find "$OUT" -name "*.apk" | sed 's/^/  /'
  echo "产物目录：$OUT"
else
  echo "已跳过 Gradle 打包（--skip-gradle）。"
fi

if [ "$SKIP_TESTS" -eq 0 ]; then
  section "Rust workspace 检查与测试"
  (cd "$SRC" && cargo check --workspace --all-targets)
  (cd "$SRC" && cargo test --workspace)
fi

section "完成"
echo "构建成功（$MODE）"
