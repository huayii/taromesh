#!/usr/bin/env bash
# Android 一键构建（在装有 Android SDK/NDK + JDK17 的 Linux/macOS 上执行）。
#
# 步骤（任何一步失败立即非零退出）：
#   1. 检查工具链（cargo-ndk / rust target / NDK / JDK / gradle）；
#   2. 生成 assets（config.ini + dev-ca.crt）；
#   3. cargo ndk 交叉编译 libclient.so（arm64-v8a 必选，x86_64 供模拟器）；
#   4. 拷进 app/src/main/jniLibs/<abi>/；
#   5. gradle assemble<Debug|Release> 出 APK（release 用 keystore.properties 签名）；
#   6. 校验签名（apksigner verify）；
#   7. 产物复制到 artifacts/android/<stamp>/；
#   8. 可选：安装并启动到指定设备（--install / --install-device / --launch）。
#
# 用法：
#   bash scripts/build.android.sh                    # release 签名 APK
#   bash scripts/build.android.sh --debug
#   bash scripts/build.android.sh --check-only       # 只检查工具链
#   bash scripts/build.android.sh --skip-tests       # 跳过 Rust workspace 测试
#   bash scripts/build.android.sh --install          # 构建后安装到默认设备
#   bash scripts/build.android.sh --install-device 198.18.243.139:5555
#   bash scripts/build.android.sh --launch           # 安装后启动应用
#   bash scripts/build.android.sh --package com.taromesh.client
#
# 环境变量（都有默认值，可覆盖）：
#   ANDROID_HOME             默认 $HOME/android-sdk
#   ANDROID_NDK_HOME         默认 $ANDROID_HOME/ndk/27.2.12479018
#   JAVA_HOME                默认 $HOME/opt/jdk17
#   TAROMESH_SIGNAL_URL      写进 config.ini 的信令地址
#   TAROMESH_ARTIFACT_DIR    产物输出目录
#   TAROMESH_ANDROID_DEVICE  默认设备（等价 --install-device）
#   TAROMESH_KEYSTORE_PROPS  签名配置（默认 <repo>/android/keystore.properties）
set -euo pipefail

SRC="$(cd "$(dirname "$0")/.." && pwd)"

# 版本号单一真源：同步到 gradle 等清单（node 缺失时告警，不阻断构建）。
if command -v node >/dev/null 2>&1; then
  node "$SRC/scripts/sync-version.mjs"
else
  echo "警告: 未找到 node，跳过版本号同步（gradle 版本可能漂移）" >&2
fi

MODE="release"
CHECK_ONLY=0
SKIP_TESTS=0
SKIP_GRADLE=0
INSTALL=0
LAUNCH=0
UNINSTALL=0
DEVICE="${TAROMESH_ANDROID_DEVICE:-}"
PACKAGE_NAME="com.taromesh.client"

while [ $# -gt 0 ]; do
  case "$1" in
    --release) MODE="release" ;;
    --debug) MODE="debug" ;;
    --check-only) CHECK_ONLY=1 ;;
    --skip-tests) SKIP_TESTS=1 ;;
    --skip-gradle) SKIP_GRADLE=1 ;;
    --install) INSTALL=1 ;;
    --launch) INSTALL=1; LAUNCH=1 ;;
    --uninstall) UNINSTALL=1 ;;
    --install-device)
      shift
      [ $# -gt 0 ] || { echo "--install-device 需要设备序列号（如 198.18.243.139:5555）" >&2; exit 2; }
      DEVICE="$1"
      INSTALL=1
      ;;
    --package)
      shift
      [ $# -gt 0 ] || { echo "--package 需要包名" >&2; exit 2; }
      PACKAGE_NAME="$1"
      ;;
    -h|--help)
      sed -n '2,36p' "$0"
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
export PATH="$HOME/.cargo/bin:$JAVA_HOME/bin:$ANDROID_HOME/platform-tools:$PATH"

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

APKSIGNER="$ANDROID_HOME/build-tools/35.0.0/apksigner"
APK_DIR=""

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

  # release 必须带签名材料：缺失时直接失败，避免打出装不上的 unsigned 包。
  KEYSTORE_PROPS="${TAROMESH_KEYSTORE_PROPS:-$SRC/android/keystore.properties}"
  if [ "$MODE" = "release" ]; then
    [ -f "$KEYSTORE_PROPS" ] \
      || fail "release 需要签名配置：$KEYSTORE_PROPS（storeFile/storePassword/keyAlias/keyPassword）"
    STORE_FILE="$(sed -n 's/^storeFile=//p' "$KEYSTORE_PROPS" | tr -d '\r' | head -1)"
    [ -n "$STORE_FILE" ] || fail "签名配置缺少 storeFile：$KEYSTORE_PROPS"
    case "$STORE_FILE" in
      /*) : ;;
      *) STORE_FILE="$SRC/android/$STORE_FILE" ;;
    esac
    [ -f "$STORE_FILE" ] || fail "找不到 keystore：$STORE_FILE"
    echo "  签名：$STORE_FILE"
  fi

  # 单元测试（config 改写规则等纯 JVM 逻辑）随构建一起跑。
  "${GRADLE_CMD[@]}" -p "$SRC/android" "$GRADLE_TASK" "$TEST_TASK"

  APK_DIR="$SRC/android/app/build/outputs/apk/$MODE"
  [ -d "$APK_DIR" ] || fail "没有 APK 输出目录：$APK_DIR"

  section "校验签名"
  if [ -x "$APKSIGNER" ]; then
    signed_ok=0
    for apk in "$APK_DIR"/*.apk; do
      [ -f "$apk" ] || continue
      echo "  $(basename "$apk")"
      if "$APKSIGNER" verify --print-certs "$apk" > /tmp/taromesh-apksigner.$$ 2>&1; then
        grep -E "Signer #1 (certificate DN|SHA-256)" /tmp/taromesh-apksigner.$$ | sed 's/^/    /'
        signed_ok=1
      else
        echo "    未签名或签名无效" >&2
      fi
    done
    rm -f /tmp/taromesh-apksigner.$$
    [ "$signed_ok" -eq 1 ] || fail "APK 未通过签名校验（$APK_DIR）"
  else
    echo "  跳过：缺少 apksigner（$APKSIGNER）" >&2
  fi

  section "收集产物"
  STAMP="$(date +%Y%m%d-%H%M%S)"
  OUT="${TAROMESH_ARTIFACT_DIR:-$SRC/artifacts/android/$STAMP}"
  mkdir -p "$OUT"
  find "$APK_DIR" -name "*.apk" -exec cp {} "$OUT/" \;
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

# ---------------------------------------------------------------------------
# 可选：安装到设备 / 启动应用（开发机 build.android.ps1 -Install 也走这里）
# ---------------------------------------------------------------------------
if [ "$INSTALL" -eq 1 ]; then
  section "安装到设备"
  [ -n "$APK_DIR" ] || fail "--install 需要先完成 Gradle 打包（不能与 --skip-gradle 同用）"
  ADB="$ANDROID_HOME/platform-tools/adb"
  [ -x "$ADB" ] || fail "缺少 adb：$ADB"

  # 未显式指定设备时：只连了一台就直接用，多台则要求显式指定。
  if [ -z "$DEVICE" ]; then
    mapfile -t ONLINE < <("$ADB" devices | awk 'NR>1 && $2=="device" {print $1}')
    [ "${#ONLINE[@]}" -gt 0 ] || fail "没有在线设备（先 adb connect <ip>:5555）"
    if [ "${#ONLINE[@]}" -gt 1 ]; then
      printf '  在线设备：%s\n' "${ONLINE[*]}" >&2
      fail "检测到多台设备，请用 --install-device <serial> 指定"
    fi
    DEVICE="${ONLINE[0]}"
  fi
  # ip:port 形式的目标先 connect（模拟器 / 无线调试）。
  if [[ "$DEVICE" == *:* ]]; then
    "$ADB" connect "$DEVICE" >/dev/null 2>&1 || true
  fi
  echo "  设备：$DEVICE"
  "$ADB" -s "$DEVICE" wait-for-device
  if [ "$UNINSTALL" -eq 1 ]; then
    echo "  卸载旧包 $PACKAGE_NAME"
    "$ADB" -s "$DEVICE" uninstall "$PACKAGE_NAME" >/dev/null 2>&1 || true
  fi

  APK_PATH="$(ls -t "$APK_DIR"/*.apk 2>/dev/null | head -1)"
  [ -n "$APK_PATH" ] || fail "找不到 APK（$APK_DIR）"

  # 无线调试/模拟器的 adb 连接偶发瞬时中断（install 会静默返回非零、无错误
  # 文本），这里重连 + 重试；真正的安装错误（签名冲突等）会原样上报。
  installed=0
  for attempt in 1 2 3; do
    [[ "$DEVICE" == *:* ]] && { "$ADB" connect "$DEVICE" >/dev/null 2>&1 || true; }
    "$ADB" -s "$DEVICE" wait-for-device
    # 已装的是不同签名的包时系统会拒绝覆盖安装，这里给出处理提示。
    if "$ADB" -s "$DEVICE" install -r --no-streaming "$APK_PATH"; then
      installed=1
      break
    fi
    echo "  第 $attempt 次安装失败，3 秒后重试 ..." >&2
    sleep 3
  done
  if [ "$installed" -ne 1 ]; then
    echo "  安装失败：若报 INSTALL_FAILED_UPDATE_INCOMPATIBLE（签名不同），" >&2
    echo "  先卸载旧包：adb -s $DEVICE uninstall $PACKAGE_NAME，或加 --uninstall 重跑" >&2
    fail "adb install 失败：$APK_PATH"
  fi
  "$ADB" -s "$DEVICE" shell dumpsys package "$PACKAGE_NAME" \
    | grep -E "versionName|versionCode" | head -2 | sed 's/^/    /'

  if [ "$LAUNCH" -eq 1 ]; then
    section "启动应用"
    "$ADB" -s "$DEVICE" shell monkey -p "$PACKAGE_NAME" \
      -c android.intent.category.LAUNCHER 1 >/dev/null 2>&1 \
      || "$ADB" -s "$DEVICE" shell am start -n "$PACKAGE_NAME/.MainActivity" >/dev/null
    echo "  已启动 $PACKAGE_NAME"
  fi
fi

section "完成"
echo "构建成功（$MODE）"
