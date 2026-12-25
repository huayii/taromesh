#!/usr/bin/env bash
# 开发机（Windows/Linux）一键：macOS release 构建 + NE 嵌入 + Developer ID
# 签名 + 可选公证。内部调用：
#   1. scripts/build.macos.sh --release   （同步、编译、GUI、E2E）
#   2. Mac 上 cargo build -p client --lib --release（NE 链接的静态库）
#   3. Mac 上 scripts/package.macos.sh    （NE 编译/签名、绿色包、App 签名、公证）
#
# 用法：
#   # 本地开发包（Apple Development 签名 + 内嵌 System Extension，可拖进
#   # /Applications 直接运行；删除 App 即清理）
#   bash scripts/build.macos-app.sh --dev
#
#   # 正式分发（先在 Mac 的 ~/taromesh-profiles 放两个 Developer ID profile）
#   bash scripts/build.macos-app.sh
#
#   # 没有 profile 时本地冒烟（ad-hoc 签名，NE 不能正式激活）
#   TAROMESH_ALLOW_ADHOC=1 bash scripts/build.macos-app.sh
#
#   # 复用已有构建，只重新打包/签名
#   bash scripts/build.macos-app.sh --skip-build
#
#   两种模式都会产出 .dmg 绿色安装包并回传到开发机 dist/macos/
#   （dev 模式用 Apple Development 签名，dist 模式用 Developer ID 签名）。
#
# 环境变量：
#   TAROMESH_MACOS_HOST           默认 apple@198.18.18.49
#   TAROMESH_MACOS_SSH_OPTS       额外 ssh 参数（CI 用 BatchMode=yes）
#   TAROMESH_KEYCHAIN_PASSWORD    SSH 构建时解锁 Mac login keychain（--dev 必需）
#   TAROMESH_NE_PROFILE_FILE      Mac 上的 NE Developer ID profile
#   TAROMESH_APP_PROFILE_FILE     Mac 上的宿主 App Developer ID profile
#   TAROMESH_NOTARY_PROFILE       notarytool keychain profile（设置后自动公证）
#   TAROMESH_ALLOW_ADHOC=1        没有 profile 时允许 ad-hoc
#   TAROMESH_SIGNAL_URL           默认 wss://ws.taromesh.com/ws
#   TAROMESH_RDP_PASSWORD         可选，写进分发包的 config.ini
set -euo pipefail

HOST="${TAROMESH_MACOS_HOST:-apple@198.18.18.49}"
SSH_OPTS="${TAROMESH_MACOS_SSH_OPTS:--o ConnectTimeout=10}"
REMOTE_DIR="${TAROMESH_MACOS_DIR:-taromesh-macos}"
NODE_BIN="${TAROMESH_MACOS_NODE_BIN:-/usr/local/bin}"
REPO="$(cd "$(dirname "$0")/.." && pwd)"
ART="$REPO/artifacts/macos"
STAMP="$(date +%Y%m%d-%H%M%S)"
LOG_DIR="$ART/$STAMP"
mkdir -p "$LOG_DIR"

SKIP_BUILD=0
MODE=dist
for arg in "$@"; do
  case "$arg" in
    --dev) MODE=dev ;;
    --skip-build) SKIP_BUILD=1 ;;
    -h|--help) sed -n '2,38p' "$0"; exit 0 ;;
    *) echo "未知参数：$arg" >&2; exit 2 ;;
  esac
done

rssh() { ssh $SSH_OPTS "$HOST" "$@"; }

# Windows（MSYS/Git Bash）从 pwsh/CMD 调用时，本地路径必须转成 Windows
# 形式：scp 用的是 Windows OpenSSH 的 scp.exe，不认 MSYS 的 /e/... 路径。
# macOS/Linux 上 cygpath 不存在，原样返回。
to_win_path() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -w "$1"; else printf '%s\n' "$1"; fi
}

# 回传 Mac 上刚生成的 dmg 到开发机 dist/macos/，并校验 SHA-256。
fetch_dmg() {
  local result_file="$1"   # 远端打包日志（dev=package.log）
  local remote_dmg local_dmg remote_hash local_hash
  # package.macos.sh 输出的是绝对路径（/Users/...），这里匹配不到属正常，
  # 由下面的 ls -t 兜底；必须 || true，否则 pipefail + set -e 会直接退出。
  remote_dmg="$(grep -oE '~/taromesh-dist/TaroMesh-[0-9-]+\.dmg' "$result_file" \
    | tail -1 | sed 's#^~#$HOME#' || true)"
  if [ -z "$remote_dmg" ]; then
    remote_dmg="$(rssh "ls -t ~/taromesh-dist/TaroMesh-*.dmg 2>/dev/null | head -1")"
  fi
  if [ -z "$remote_dmg" ]; then
    echo "警告：Mac 上未找到 dmg（package.macos*.sh 是否设置了 TAROMESH_DMG=0？）" >&2
    return 1
  fi
  DIST="$REPO/dist/macos"
  mkdir -p "$DIST"
  local_dmg="$DIST/$(basename "$remote_dmg")"
  scp $SSH_OPTS "$HOST:$remote_dmg" "$(to_win_path "$local_dmg")" >/dev/null
  remote_hash="$(rssh "shasum -a 256 '$remote_dmg' | cut -d' ' -f1")"
  # 本机哈希工具（Git Bash 的 sha256sum/shasum）只认 MSYS 路径，不能传
  # cygpath -w 的 E:\... 反斜杠路径；scp 才需要 Windows 路径。
  if command -v sha256sum >/dev/null 2>&1; then
    local_hash="$(sha256sum "$local_dmg" | cut -d' ' -f1)"
  else
    local_hash="$(shasum -a 256 "$local_dmg" 2>/dev/null | cut -d' ' -f1 || true)"
  fi
  if [ -n "$remote_hash" ] && [ -n "$local_hash" ] && [ "$remote_hash" != "$local_hash" ]; then
    echo "错误：dmg 回传后 SHA-256 不一致（$remote_dmg）" >&2
    return 1
  fi
  printf '  dmg: %s\n' "$local_dmg"
}

START=$(date +%s)
STEP="准备"
fail() {
  local end; end=$(date +%s)
  printf '\n失败：%s（耗时 %ss）\n' "$STEP" "$((end - START))" >&2
  exit 1
}
trap fail ERR

if [ "$SKIP_BUILD" -eq 0 ]; then
  STEP="macOS release 构建"
  if [ "$MODE" = "dev" ]; then
    TAROMESH_MACOS_SSH_OPTS="$SSH_OPTS" bash "$REPO/scripts/build.macos.sh" --release --skip-tests --skip-e2e \
      2>&1 | tee "$LOG_DIR/build.log"
  else
    TAROMESH_MACOS_SSH_OPTS="$SSH_OPTS" bash "$REPO/scripts/build.macos.sh" --release --skip-tests \
      2>&1 | tee "$LOG_DIR/build.log"
  fi
fi

STEP="编译 libclient.a（NE 静态库）"
rssh "export PATH=\"\$HOME/.cargo/bin:$NODE_BIN:/opt/homebrew/bin:\$PATH\"
  cd \"\$HOME/$REMOTE_DIR\" && cargo build -p client --lib --release" \
  2>&1 | tee "$LOG_DIR/lib.log"

if [ "$MODE" = "dev" ]; then
  STEP="Xcode 聚合构建 + 本地开发签名（TaroMesh.app）"
  rssh "bash -s" >"$LOG_DIR/package.log" 2>&1 <<REMOTE
set -euo pipefail
export PATH="\$HOME/.cargo/bin:$NODE_BIN:/opt/homebrew/bin:\$PATH"
cd "\$HOME/$REMOTE_DIR"

KEYCHAIN_PASSWORD='${TAROMESH_KEYCHAIN_PASSWORD:-}'
if [ -n "\$KEYCHAIN_PASSWORD" ]; then
  security unlock-keychain -p "\$KEYCHAIN_PASSWORD" "\$HOME/Library/Keychains/login.keychain-db" >/dev/null 2>&1 || true
  security set-key-partition-list -S apple-tool:,apple:,codesign: -s \
    -k "\$KEYCHAIN_PASSWORD" "\$HOME/Library/Keychains/login.keychain-db" >/dev/null 2>&1 || true
fi

# 源码同步时 Xcode 工程会被保留；这里仍重新生成一次，保证与 project.yml 一致。
(cd ios/xcode && xcodegen generate)

# build.macos.sh 已经编译好 Rust/Tauri；聚合脚本只做组装与签名。
export TAROMESH_SKIP_RUST_BUILD=1
export TAROMESH_SKIP_GUI_BUILD=1
# libclient.a 已在上面用普通 cargo 环境构建好；跳过 Xcode 里的 pre-build
# （Xcode 环境会让 sqlite 等 C 依赖按不同指纹重编，慢好几分钟）。
export TAROMESH_SKIP_LIBCLIENT_BUILD=1
export TAROMESH_SIGNAL_URL='${TAROMESH_SIGNAL_URL:-wss://ws.taromesh.com/ws}'
export TAROMESH_RDP_PASSWORD='${TAROMESH_RDP_PASSWORD:-}'
export TAROMESH_KEYCHAIN_PASSWORD="\$KEYCHAIN_PASSWORD"

xcodebuild \
  -project ios/xcode/TaroMeshNE.xcodeproj \
  -scheme TaroMeshApp \
  -configuration Release \
  -sdk macosx \
  -derivedDataPath "\$HOME/taromesh-ne-build" \
  ARCHS="\$(uname -m)" ONLY_ACTIVE_ARCH=YES \
  TAROMESH_SKIP_LIBCLIENT_BUILD=1 \
  build

ls -lh "\$HOME/taromesh-dist/TaroMesh.app/Contents/MacOS/client-gui"
REMOTE
  # 失败时把远端日志最后一段打出来（rssh heredoc 的退出码已由 set -e 捕获）。
  cat "$LOG_DIR/package.log"

  STEP="回传产物"
  rssh "ls ~/taromesh-dist/TaroMesh.app >/dev/null"
  rm -rf "$ART/TaroMesh.app"
  scp $SSH_OPTS -r "$HOST:taromesh-dist/TaroMesh.app" "$(to_win_path "$ART")/" >/dev/null
  # zip 保留可执行位；.app 目录经 NTFS 回传后不可直接拷回 Mac 启动。
  scp $SSH_OPTS "$HOST:taromesh-dist/TaroMesh-"*.zip "$(to_win_path "$ART")/" >/dev/null 2>&1 || true
  cp "$LOG_DIR/package.log" "$ART/" 2>/dev/null || true
  STEP="回传 dmg"
  fetch_dmg "$LOG_DIR/package.log"

  END=$(date +%s)
  printf '\n完成：%s，耗时 %ss\n  App：%s\n  日志：%s\n' "$HOST" "$((END - START))" "$ART/TaroMesh.app" "$LOG_DIR"
  exit 0
fi

STEP="打包 / 签名 / 公证"
rssh "export PATH=\"\$HOME/.cargo/bin:$NODE_BIN:/opt/homebrew/bin:\$PATH\"
  if [ -n '${TAROMESH_KEYCHAIN_PASSWORD:-}' ]; then
    security unlock-keychain -p '${TAROMESH_KEYCHAIN_PASSWORD:-}' \"\$HOME/Library/Keychains/login.keychain-db\" >/dev/null 2>&1 || true
    security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k '${TAROMESH_KEYCHAIN_PASSWORD:-}' \"\$HOME/Library/Keychains/login.keychain-db\" >/dev/null 2>&1 || true
  fi
  cd \"\$HOME/$REMOTE_DIR\"
  export TAROMESH_SIGNAL_URL='${TAROMESH_SIGNAL_URL:-wss://ws.taromesh.com/ws}'
  export TAROMESH_RDP_PASSWORD='${TAROMESH_RDP_PASSWORD:-}'
  export TAROMESH_SIGN_IDENTITY='${TAROMESH_SIGN_IDENTITY:-}'
  export TAROMESH_TEAM_ID='${TAROMESH_TEAM_ID:-}'
  export TAROMESH_CA_FILE='${TAROMESH_CA_FILE:-}'
  export TAROMESH_NE_PROFILE_FILE='${TAROMESH_NE_PROFILE_FILE:-}'
  export TAROMESH_APP_PROFILE_FILE='${TAROMESH_APP_PROFILE_FILE:-}'
  export TAROMESH_NOTARY_PROFILE='${TAROMESH_NOTARY_PROFILE:-}'
  export TAROMESH_ALLOW_ADHOC='${TAROMESH_ALLOW_ADHOC:-0}'
  bash scripts/package.macos.sh
" 2>&1 | tee "$LOG_DIR/package.log"

STEP="回传产物"
rssh "ls ~/taromesh-dist/TaroMesh.app >/dev/null"
rm -rf "$ART/TaroMesh.app"
scp $SSH_OPTS -r "$HOST:taromesh-dist/TaroMesh.app" "$(to_win_path "$ART")/" >/dev/null
scp $SSH_OPTS "$HOST:taromesh-dist/TaroMesh-"*.zip "$(to_win_path "$ART")/" >/dev/null 2>&1 || true
cp "$LOG_DIR"/*.log "$ART/" 2>/dev/null || true
STEP="回传 dmg"
fetch_dmg "$LOG_DIR/package.log"

END=$(date +%s)
printf '\n完成：%s，耗时 %ss\n  App：%s\n  日志：%s\n' "$HOST" "$((END - START))" "$ART/TaroMesh.app" "$LOG_DIR"
