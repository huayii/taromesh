#!/usr/bin/env bash
# TaroMesh iOS 一键构建（开发机 Windows/Linux 通过 SSH 驱动 Mac）。
#
#   bash scripts/build.ios.sh                # 同步 + Release 模拟器构建 + 回传
#   bash scripts/build.ios.sh --device       # 真机构建（需要 iOS 签名 profile）
#   bash scripts/build.ios.sh --debug        # Debug 构建
#   bash scripts/build.ios.sh --check-only   # 只检查远端工具链
#   bash scripts/build.ios.sh --skip-sync    # 复用远端源码（只重跑构建）
#   bash scripts/build.ios.sh --no-artifacts # 不回传 .app
#   bash scripts/build.ios.sh --install      # 构建后自动装到已启动的模拟器并截图
#
# 说明：
#   * iOS 的 Rust 静态库（libclient.a）由 scripts/build-ios-lib.sh 生成；
#   * 模拟器构建用 CODE_SIGNING_ALLOWED=NO，不需要证书/profile；
#   * 真机构建需要 developer.apple.com 上的 iOS App ID（com.taromesh.client /
#     com.taromesh.client.ne，开启 Network Extension + App Groups）与对应
#     Development profile；
#   * 远端工作目录默认与 macOS 相同（复用 cargo target 缓存，省磁盘）。
#
# 环境变量：
#   TAROMESH_MACOS_HOST / TAROMESH_MACOS_SSH_OPTS   SSH 连接（与 build.macos.sh 相同）
#   TAROMESH_IOS_DIR                              远端工作目录，默认 taromesh-macos
#   TAROMESH_SIGNAL_URL                           写进 config.ini 的信令地址
#   TAROMESH_CA_FILE                              dev-ca.crt 来源（默认 <repo>/certs）
set -euo pipefail

HOST="${TAROMESH_MACOS_HOST:-apple@198.18.18.49}"
SSH_OPTS="${TAROMESH_MACOS_SSH_OPTS:--o ConnectTimeout=10}"
REMOTE_DIR="${TAROMESH_IOS_DIR:-${TAROMESH_MACOS_DIR:-taromesh-macos}}"
NODE_BIN="${TAROMESH_MACOS_NODE_BIN:-/usr/local/bin}"
REPO="$(cd "$(dirname "$0")/.." && pwd)"

# Windows 上从 pwsh/CMD 调用时 PATH 里没有 Git Bash 的 /usr/bin，
# find/scp/tar/sort/du 会命中 Windows 自带工具（find.exe 报 "Parameter format
# not correct"；sort.exe 不认 -u）。这里把 /usr/bin 提到最前，保证同步/打包用的
# 都是 MSYS/GNU 工具；macOS/Linux 上 /usr/bin 本就在 PATH 中，此调整无副作用。
case "$(uname -s 2>/dev/null)" in
  MINGW*|MSYS*|CYGWIN*) export PATH="/usr/bin:/bin:$PATH" ;;
esac

# 版本号单一真源：同步到 project.yml / Info.plist 等清单，源码同步到 Mac 前完成。
if command -v node >/dev/null 2>&1; then
  node "$REPO/scripts/sync-version.mjs"
else
  echo "警告: 未找到 node，跳过版本号同步（project.yml 版本可能漂移）" >&2
fi

ART="$REPO/artifacts/ios"
STAMP="$(date +%Y%m%d-%H%M%S)"
LOG_DIR="$ART/$STAMP"
mkdir -p "$LOG_DIR"

PROFILE="Release"
SDK="iphonesimulator"
DESTINATION="generic/platform=iOS Simulator"
SIGN_ARGS=(CODE_SIGNING_ALLOWED=NO)
SKIP_SYNC=0
INSTALL=0
CHECK_ONLY=0
NO_ARTIFACTS=0
for arg in "$@"; do
  case "$arg" in
    --device)
      SDK="iphoneos"
      DESTINATION="generic/platform=iOS"
      SIGN_ARGS=()
      ;;
    --simulator) SDK="iphonesimulator"; DESTINATION="generic/platform=iOS Simulator"; SIGN_ARGS=(CODE_SIGNING_ALLOWED=NO) ;;
    --debug) PROFILE="Debug" ;;
    --release) PROFILE="Release" ;;
    --skip-sync) SKIP_SYNC=1 ;;
    --check-only) CHECK_ONLY=1 ;;
    --no-artifacts) NO_ARTIFACTS=1 ;;
    --install) INSTALL=1 ;;
    -h|--help) sed -n '2,26p' "$0"; exit 0 ;;
    *) echo "未知参数：$arg" >&2; exit 2 ;;
  esac
done

START=$(date +%s)
STEP="准备"
fail() {
  local end; end=$(date +%s)
  printf '\n失败：%s（耗时 %ss）\n' "$STEP" "$((end - START))" >&2
  exit 1
}
trap fail ERR
say() { printf '%s\n' "$*"; }
section() { printf '\n== %s\n' "$*"; }
rssh() { ssh $SSH_OPTS "$HOST" "$@"; }

section "[1/4] 环境检查（$HOST）"
STEP="环境检查"
rssh 'true' >/dev/null
rssh "export PATH=\"\$HOME/.cargo/bin:$NODE_BIN:/opt/homebrew/bin:\$PATH\"
  set -e
  echo \"host: \$(hostname) \$(sw_vers -productVersion) \$(uname -m)\"
  for tool in cargo rustc xcodebuild xcodegen xcrun python3 tar; do
    command -v \$tool >/dev/null || { echo \"缺少命令：\$tool\"; exit 1; }
  done
  xcodebuild -version | head -1
  rustc --version
  command -v rustup >/dev/null && rustup target list --installed | grep -E 'apple-ios' || true
" | tee "$LOG_DIR/env.log"

if [ "$CHECK_ONLY" -eq 1 ]; then
  say ""
  say "iOS 工具链检查通过：$HOST"
  exit 0
fi

if [ "$SKIP_SYNC" -eq 0 ]; then
  section "[2/4] 同步源码到 $HOST:$REMOTE_DIR"
  STEP="同步源码"
  cd "$REPO"
  archive="$(mktemp "${TMPDIR:-/tmp}/taromesh-ios-src.XXXXXX.tgz")"
  manifest="$(mktemp "${TMPDIR:-/tmp}/taromesh-ios-files.XXXXXX.txt")"
  cleanup_sync() { rm -f "$archive" "$manifest"; }
  trap cleanup_sync EXIT

  files="$(git ls-files -co --exclude-standard | while IFS= read -r f; do [ -e "$f" ] && printf '%s\n' "$f"; done)"
  # Windows 上从 pwsh/CMD 调用时 PATH 里 C:\Windows\system32 的 find.exe 可能
  # 抢占 Git Bash 的 GNU find（报 "FIND: Parameter format not correct"）；
  # 先探测 --version（GNU find 支持，Windows find.exe 不支持），不行就用
  # /usr/bin/find（Git Bash 自带；macOS/Linux 上 /usr/bin/find 本就是系统 find）。
  FIND_BIN="find"
  if ! find --version >/dev/null 2>&1; then
    if [ -x /usr/bin/find ]; then FIND_BIN="/usr/bin/find"; fi
  fi
  if [ -f web/dist/index.html ]; then
    extra="$("$FIND_BIN" web/dist -type f | sed 's#^\./##')"
    files="$(printf '%s\n%s\n' "$files" "$extra" | sort -u)"
  fi
  # 开发 CA 是公开证书、且被 .gitignore 忽略：显式带上，供 iOS 包内分发。
  if [ -f certs/dev-ca.crt ]; then
    files="$(printf '%s\n%s\n' "$files" "certs/dev-ca.crt" | sort -u)"
  fi
  [ -n "$files" ] || { echo "git ls-files 没有返回文件" >&2; exit 1; }
  printf '%s\n' "$files" > "$manifest"
  tar_args=(-czf "$archive" -T "$manifest")
  if tar --version 2>/dev/null | grep -q 'GNU tar'; then
    tar_args=(--force-local "${tar_args[@]}")
  fi
  tar "${tar_args[@]}"
  say "    $(wc -l < "$manifest") 个文件，$(du -h "$archive" | cut -f1)"

  # 保留编译缓存（target / node_modules / client-gui 的独立 workspace target）
  # 与 xcodegen 生成的工程，避免每次从零重编。
  rssh "mkdir -p \"\$HOME/$REMOTE_DIR\" && cd \"\$HOME/$REMOTE_DIR\" && \
    find . -mindepth 1 -maxdepth 1 ! -name target ! -name ios ! -name client-gui -exec rm -rf {} + && \
    if [ -d client-gui ]; then \
      find client-gui -mindepth 1 -maxdepth 1 ! -name src-tauri ! -name node_modules -exec rm -rf {} +; \
      if [ -d client-gui/src-tauri ]; then find client-gui/src-tauri -mindepth 1 -maxdepth 1 ! -name target -exec rm -rf {} +; fi; \
    fi"
  scp $SSH_OPTS "$archive" "$HOST:taromesh-ios-src.tgz" >/dev/null
  rssh "cd \"\$HOME/$REMOTE_DIR\" && tar -xzf \"\$HOME/taromesh-ios-src.tgz\" && rm -f \"\$HOME/taromesh-ios-src.tgz\""
else
  section "[2/4] 跳过源码同步"
fi

section "[3/4] 生成工程并构建（$PROFILE / $SDK）"
STEP="iOS 构建"
ARCH="$(rssh 'uname -m' | tr -d '\r')"
if [ "$ARCH" = "arm64" ]; then
  SIM_ARCH="arm64"
else
  SIM_ARCH="x86_64"
fi
BUILD_ARCH="$ARCH"
[ "$SDK" = "iphonesimulator" ] && BUILD_ARCH="$SIM_ARCH"
CURRENT_ARCH="$ARCH"
[ "$SDK" = "iphonesimulator" ] && CURRENT_ARCH="$SIM_ARCH"

rssh "export PATH=\"\$HOME/.cargo/bin:$NODE_BIN:/opt/homebrew/bin:\$PATH\"
  set -e
  cd \"\$HOME/$REMOTE_DIR\"
  export TAROMESH_SIGNAL_URL='${TAROMESH_SIGNAL_URL:-wss://198.18.18.5:8081/ws}'
  bash scripts/prepare-ios-resources.sh
  (cd ios/xcode-ios && xcodegen generate)
  PLATFORM_NAME='$SDK' CURRENT_ARCH='$CURRENT_ARCH' CONFIGURATION='$PROFILE' bash scripts/build-ios-lib.sh
  rm -rf \"\$HOME/taromesh-ios-build\"
  xcodebuild \
    -project ios/xcode-ios/TaroMeshIOS.xcodeproj \
    -scheme TaroMeshIOS \
    -configuration '$PROFILE' \
    -sdk '$SDK' \
    -destination '$DESTINATION' \
    -derivedDataPath \"\$HOME/taromesh-ios-build\" \
    ARCHS='$BUILD_ARCH' ONLY_ACTIVE_ARCH=YES \
    ${SIGN_ARGS[*]:-} \
    build
  ls -d \"\$HOME/taromesh-ios-build/Build/Products/$PROFILE-$SDK\"/*.app
" 2>&1 | tee "$LOG_DIR/build.log"

if [ "$NO_ARTIFACTS" -eq 0 ]; then
  section "[4/4] 回传产物到 artifacts/ios/ 与 dist/ios/"
  STEP="回传产物"
  DIST="$REPO/dist/ios"
  mkdir -p "$DIST"
  rssh "cd \"\$HOME/taromesh-ios-build/Build/Products/$PROFILE-$SDK\" && ditto -c -k --keepParent TaroMeshIOS.app \"\$HOME/TaroMeshIOS-$STAMP.zip\""
  scp $SSH_OPTS "$HOST:TaroMeshIOS-$STAMP.zip" "$ART/" >/dev/null
  # dist/ios 只保留本次构建的包，避免旧版本堆积。
  rm -f "$DIST"/TaroMeshIOS-*.zip
  cp "$ART/TaroMeshIOS-$STAMP.zip" "$DIST/TaroMeshIOS-$STAMP.zip"
  rssh "rm -f \"\$HOME/TaroMeshIOS-$STAMP.zip\""
  say "    $ART/TaroMeshIOS-$STAMP.zip"
  say "    $DIST/TaroMeshIOS-$STAMP.zip"
else
  section "[4/4] 跳过回传（--no-artifacts）"
fi

if [ "$INSTALL" -eq 1 ]; then
  if [ "$SDK" != "iphonesimulator" ]; then
    say "    --install 只支持模拟器构建（真机请在 Xcode 里 Run）"
  else
    section "安装到模拟器并启动（--install）"
    STEP="模拟器安装"
    rssh "set -e
      DEV=\$(xcrun simctl list devices available | grep -E 'iPhone' | head -1 | sed -E 's/.*\(([0-9A-F-]{36})\).*/\1/')
      [ -n \"\$DEV\" ] || { echo '没有可用的 iPhone 模拟器'; exit 1; }
      xcrun simctl boot \"\$DEV\" 2>/dev/null || true
      xcrun simctl install \"\$DEV\" \"\$HOME/taromesh-ios-build/Build/Products/$PROFILE-$SDK/TaroMeshIOS.app\"
      xcrun simctl launch \"\$DEV\" com.taromesh.client
      sleep 6
      xcrun simctl io \"\$DEV\" screenshot \"\$HOME/taromesh-ios-sim.png\" >/dev/null 2>&1 || true
      echo \"simulator=\$DEV\"
    " 2>&1 | tee "$LOG_DIR/install.log"
    scp $SSH_OPTS "$HOST:taromesh-ios-sim.png" "$ART/" >/dev/null 2>&1 || true
    rssh "rm -f \"\$HOME/taromesh-ios-sim.png\""
    say "    截图：$ART/taromesh-ios-sim.png（如已生成）"
  fi
fi

END=$(date +%s)
say ""
say "完成：$HOST（$PROFILE / $SDK），耗时 $((END - START))s"
say "  日志：$LOG_DIR/build.log"
