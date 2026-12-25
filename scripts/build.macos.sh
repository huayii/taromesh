#!/usr/bin/env bash
# TaroMesh macOS 一键构建 / 测试 / 打包（Windows/Linux 开发机通过 SSH 驱动）。
#
#   bash scripts/build.macos.sh                     # 同步 + 编译(debug) + 全量测试 + GUI + E2E + 回传
#   bash scripts/build.macos.sh --release           # Rust 产物用 release（E2E 仍用同 profile）
#   bash scripts/build.macos.sh --skip-gui          # 不构建 Tauri GUI
#   bash scripts/build.macos.sh --skip-tests        # 跳过 cargo test
#   bash scripts/build.macos.sh --skip-e2e          # 跳过 scripts/macos-e2e.sh
#   bash scripts/build.macos.sh --no-artifacts      # 不回传产物
#
# 环境变量：
#   TAROMESH_MACOS_HOST      默认 apple@198.18.18.49
#   TAROMESH_MACOS_DIR       远端工作目录（相对 $HOME），默认 taromesh-macos
#   TAROMESH_MACOS_SSH_OPTS  额外 ssh 参数，默认 "-o ConnectTimeout=10"
#                          CI 里建议 "-o BatchMode=yes"；本机无密钥时可用
#                          SSH_ASKPASS + SSH_ASKPASS_REQUIRE=force 走密码认证。
#   TAROMESH_MACOS_NODE_BIN  提供 node/pnpm 的目录，默认 /usr/local/bin
#
# 约定（AGENTS.md）：
#   * 源码唯一来源是开发机仓库；远端只做编译/测试，不回传源码、不改远端源文件；
#   * 每次同步前清空远端工作目录（保留 target 作为纯编译缓存）；
#   * 任一步失败立即非零退出，并打印失败步骤与耗时；
#   * 产物与日志回传到 artifacts/macos/（已 gitignore）。
set -euo pipefail

HOST="${TAROMESH_MACOS_HOST:-apple@198.18.18.49}"
REMOTE_DIR="${TAROMESH_MACOS_DIR:-taromesh-macos}"
SSH_OPTS="${TAROMESH_MACOS_SSH_OPTS:--o ConnectTimeout=10}"
NODE_BIN="${TAROMESH_MACOS_NODE_BIN:-/usr/local/bin}"
REPO="$(cd "$(dirname "$0")/.." && pwd)"

# Windows 上从 pwsh/CMD 调用本脚本时，PATH 里没有 Git Bash 的 /usr/bin，
# find/scp/tar/mktemp 会命中 Windows 自带工具（find.exe 报 "Parameter format
# not correct"；scp.exe 不认 /tmp 路径，报 "The system cannot find the file
# specified"）。这里把 /usr/bin 提到最前，保证同步/打包用的都是 MSYS/GNU
# 工具；macOS/Linux 上 /usr/bin 本就在 PATH 中，此调整无副作用。
case "$(uname -s 2>/dev/null)" in
  MINGW*|MSYS*|CYGWIN*) export PATH="/usr/bin:/bin:$PATH" ;;
esac

# 版本号单一真源：同步到 Tauri 等清单，源码同步到 Mac 前完成。
if command -v node >/dev/null 2>&1; then
  node "$REPO/scripts/sync-version.mjs"
else
  echo "警告: 未找到 node，跳过版本号同步（Tauri 版本可能漂移）" >&2
fi

ART="$REPO/artifacts/macos"
STAMP="$(date +%Y%m%d-%H%M%S)"

PROFILE="debug"
CARGO_PROFILE_ARGS=()
SKIP_TESTS=0
SKIP_GUI=0
SKIP_E2E=0
NO_ARTIFACTS=0
CHECK_ONLY=0
SYNC_ONLY=0
for arg in "$@"; do
  case "$arg" in
    --release) PROFILE="release"; CARGO_PROFILE_ARGS=(--release) ;;
    --debug) PROFILE="debug"; CARGO_PROFILE_ARGS=() ;;
    --skip-tests) SKIP_TESTS=1 ;;
    --skip-gui) SKIP_GUI=1 ;;
    --skip-e2e) SKIP_E2E=1 ;;
    --no-artifacts) NO_ARTIFACTS=1 ;;
    --check-only) CHECK_ONLY=1 ;;
    --sync-only) SYNC_ONLY=1 ;;
    -h|--help) sed -n '2,30p' "$0"; exit 0 ;;
    *) echo "未知参数：$arg" >&2; exit 2 ;;
  esac
done

START=$(date +%s)
STEP="准备"
LOG_DIR="$ART/$STAMP"
mkdir -p "$LOG_DIR"

say() { printf '%s\n' "$*"; }
section() { printf '\n== %s\n' "$*"; }
fail() {
  local end; end=$(date +%s)
  say ""
  say "macOS 构建失败：$STEP（耗时 $((end - START))s）"
  exit 1
}
trap fail ERR

rssh() { ssh $SSH_OPTS "$HOST" "$@"; }
remote_path() { printf '%s/%s' "\$HOME" "$REMOTE_DIR"; }

section "[1/7] 环境检查（$HOST）"
STEP="环境检查"
rssh 'true' >/dev/null
rssh "export PATH=\"\$HOME/.cargo/bin:$NODE_BIN:/opt/homebrew/bin:\$PATH\"
  set -e
  echo \"host: \$(hostname) \$(sw_vers -productVersion) \$(uname -m)\"
  for tool in cargo rustc node pnpm xcode-select tar; do
    command -v \$tool >/dev/null || { echo \"缺少命令：\$tool\"; exit 1; }
  done
  rustc --version
  cargo --version
  node --version
  pnpm --version
  xcode-select -p
  command -v python3 >/dev/null || echo '警告：缺少 python3，macos-e2e.sh 会失败'
  command -v sqlite3 >/dev/null || echo '警告：缺少 sqlite3，macos-e2e.sh 会失败'
" | tee "$LOG_DIR/env.log"

if [ "$CHECK_ONLY" -eq 1 ]; then
  say ""
  say "macOS 工具链检查通过：$HOST"
  exit 0
fi

section "[2/7] 同步源码到 $HOST:$REMOTE_DIR"
STEP="同步源码"
cd "$REPO"
archive="$(mktemp "${TMPDIR:-/tmp}/taromesh-macos-src.XXXXXX.tgz")"
manifest="$(mktemp "${TMPDIR:-/tmp}/taromesh-macos-files.XXXXXX.txt")"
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
  # web-server 用 rust-embed 把 web/dist 编进二进制；它是 gitignore 产物。
  extra="$("$FIND_BIN" web/dist -type f | sed 's#^\./##')"
  files="$(printf '%s\n%s\n' "$files" "$extra" | sort -u)"
fi
if [ -z "$files" ]; then echo "git ls-files 没有返回文件" >&2; exit 1; fi
printf '%s\n' "$files" > "$manifest"
tar_args=(-czf "$archive" -T "$manifest")
if tar --version 2>/dev/null | grep -q 'GNU tar'; then
  tar_args=(--force-local "${tar_args[@]}")
fi
tar "${tar_args[@]}"
say "    $(wc -l < "$manifest") 个文件，$(du -h "$archive" | cut -f1)"

# 保留编译缓存与 Xcode 工程：
#   * target/：主工作区 Rust 缓存；
#   * client-gui/src-tauri/target/：Tauri GUI 的独立 workspace 缓存
#     （不保留的话每次同步都从零重编 Tauri，约多花 30 分钟）；
#   * client-gui/node_modules/：pnpm 安装缓存；
#   * ios/xcode/TaroMeshNE.xcodeproj：xcodegen 生成、不入库。
rssh "mkdir -p \"\$HOME/$REMOTE_DIR\" && cd \"\$HOME/$REMOTE_DIR\" && \
  find . -mindepth 1 -maxdepth 1 ! -name target ! -name ios ! -name client-gui -exec rm -rf {} + && \
  if [ -d client-gui ]; then \
    find client-gui -mindepth 1 -maxdepth 1 ! -name src-tauri ! -name node_modules -exec rm -rf {} +; \
    if [ -d client-gui/src-tauri ]; then find client-gui/src-tauri -mindepth 1 -maxdepth 1 ! -name target -exec rm -rf {} +; fi; \
  fi && \
  if [ -d ios ]; then find ios -mindepth 1 -maxdepth 1 ! -name xcode -exec rm -rf {} +; fi && \
  if [ -d ios/xcode ]; then find ios/xcode -mindepth 1 -maxdepth 1 ! -name TaroMeshNE.xcodeproj -exec rm -rf {} +; fi"
# scp 的**本地**文件路径需要是 Windows 形式：Windows OpenSSH 的 scp 不认
# MSYS 的 /tmp/...（报 "The system cannot find the file specified"）；远端
# 参数（HOST:path）必须保持原样。macOS/Linux 上 cygpath 不存在，原样返回。
to_win_path() {
  if command -v cygpath >/dev/null 2>&1; then cygpath -w "$1"; else printf '%s\n' "$1"; fi
}
scp $SSH_OPTS "$(to_win_path "$archive")" "$HOST:taromesh-macos-src.tgz" >/dev/null
rssh "cd \"\$HOME/$REMOTE_DIR\" && tar -xzf \"\$HOME/taromesh-macos-src.tgz\" && rm -f \"\$HOME/taromesh-macos-src.tgz\""

if [ "$SYNC_ONLY" -eq 1 ]; then
  say ""
  say "源码已同步到 $HOST:$REMOTE_DIR（--sync-only）"
  exit 0
fi

section "[3/7] 编译 Rust（$PROFILE）"
STEP="编译 Rust"
rssh "export PATH=\"\$HOME/.cargo/bin:$NODE_BIN:/opt/homebrew/bin:\$PATH\"
  export CARGO_TERM_COLOR=never
  cd \"\$HOME/$REMOTE_DIR\"
  set -e
  cargo build --workspace --bins ${CARGO_PROFILE_ARGS[*]:-}
  cargo build -p client --features server --bin clientd ${CARGO_PROFILE_ARGS[*]:-}
  cargo build -p client --bin rdp-probe ${CARGO_PROFILE_ARGS[*]:-}
  # 键鼠注入助手（macOS 被控端；appex 自身没有辅助功能授权）
  cargo build -p rdp --features host --bin taromesh-input ${CARGO_PROFILE_ARGS[*]:-}
  # 自动更新器（check/download 需要 update feature）
  cargo build -p client --features update --bin taromesh-updater ${CARGO_PROFILE_ARGS[*]:-}
  ls -lh target/$PROFILE/client target/$PROFILE/clientd target/$PROFILE/web-server \
        target/$PROFILE/ipc-probe target/$PROFILE/rdp-probe target/$PROFILE/service-installer \
        target/$PROFILE/taromesh-tray target/$PROFILE/taromesh-updater
" 2>&1 | tee "$LOG_DIR/build.log"

if [ "$SKIP_TESTS" -eq 0 ]; then
  section "[4/7] 运行 cargo test"
  STEP="cargo test"
  # macOS 上 RDP 的屏幕采集测试没有显示器依赖；--no-fail-fast 让失败项全部列出。
  rssh "export PATH=\"\$HOME/.cargo/bin:$NODE_BIN:/opt/homebrew/bin:\$PATH\"
    export CARGO_TERM_COLOR=never
    cd \"\$HOME/$REMOTE_DIR\"
    set -o pipefail
    cargo test --workspace --no-fail-fast -- --test-threads=4
    cargo test -p client --features server -- --test-threads=4
  " 2>&1 | tee "$LOG_DIR/test.log"
else
  section "[4/7] 跳过 cargo test"
fi

GUI_BUNDLE=""
if [ "$SKIP_GUI" -eq 0 ]; then
  section "[5/7] 构建 Tauri GUI（.app）"
  STEP="构建 Tauri GUI"
  rssh "export PATH=\"\$HOME/.cargo/bin:$NODE_BIN:/opt/homebrew/bin:\$PATH\"
    export CARGO_TERM_COLOR=never
    cd \"\$HOME/$REMOTE_DIR\"
    set -e
    pnpm --dir client-gui install --frozen-lockfile
    # 改名后旧 bundle（如 NodeDock.app）会留在保留的 Tauri target 里；
    # tauri build 不会清理它，后面的 find -print -quit 会先选中旧 App，
    # 把旧名字的包当成本次产物回传。构建前先清掉本目录的旧 .app。
    # 注意：远端默认是 zsh，空的 *.app 通配会触发 "no matches found" 并
    # 在 set -e 下中断，所以用 find 并对不存在目录容错。
    find client-gui/src-tauri/target/release/bundle/macos -maxdepth 1 -name '*.app' -exec rm -rf {} + 2>/dev/null || true
    pnpm --dir client-gui tauri build --bundles app
    find client-gui/src-tauri/target/release/bundle -maxdepth 3 -name '*.app' -print
  " 2>&1 | tee "$LOG_DIR/gui.log"
  GUI_BUNDLE="$(rssh "cd \"\$HOME/$REMOTE_DIR\" && find client-gui/src-tauri/target/release/bundle -maxdepth 3 -name '*.app' -print -quit" | tr -d '\r')"
  if [ -z "$GUI_BUNDLE" ]; then
    echo "Tauri 构建结束但未找到 .app 产物" >&2
    exit 1
  fi
else
  section "[5/7] 跳过 Tauri GUI"
fi

if [ "$SKIP_E2E" -eq 0 ]; then
  section "[6/7] macOS 双节点 E2E"
  STEP="macOS E2E"
  rssh "export PATH=\"\$HOME/.cargo/bin:$NODE_BIN:/opt/homebrew/bin:\$PATH\"
    export TAROMESH_BIN=\"\$HOME/$REMOTE_DIR/target/$PROFILE\"
    export TAROMESH_E2E_DIR=\"\$HOME/taromesh-e2e\"
    cd \"\$HOME/$REMOTE_DIR\"
    bash scripts/macos-e2e.sh
  " 2>&1 | tee "$LOG_DIR/e2e.log"
else
  section "[6/7] 跳过 macOS E2E"
fi

if [ "$NO_ARTIFACTS" -eq 0 ]; then
  section "[7/7] 回传产物到 artifacts/macos/ 与 dist/macos/"
  STEP="回传产物"
  DIST="$REPO/dist/macos"
  mkdir -p "$ART/bin-$PROFILE" "$DIST"
  for bin in client clientd web-server ipc-probe rdp-probe service-installer taromesh-tray taromesh-updater; do
    scp $SSH_OPTS "$HOST:$REMOTE_DIR/target/$PROFILE/$bin" "$(to_win_path "$ART/bin-$PROFILE/$bin")" >/dev/null
    scp $SSH_OPTS "$HOST:$REMOTE_DIR/target/$PROFILE/$bin" "$(to_win_path "$DIST/$bin")" >/dev/null
    chmod +x "$DIST/$bin" 2>/dev/null || true
  done
  if [ -n "$GUI_BUNDLE" ]; then
    rm -rf "$ART/$(basename "$GUI_BUNDLE")"
    scp -r $SSH_OPTS "$HOST:$REMOTE_DIR/$GUI_BUNDLE" "$(to_win_path "$ART")/" >/dev/null
    # dist/macos 只保留本次构建的 .app，避免改名/旧版本残留混淆。
    rm -rf "$DIST"/*.app
    scp -r $SSH_OPTS "$HOST:$REMOTE_DIR/$GUI_BUNDLE" "$(to_win_path "$DIST")/" >/dev/null
  fi
  cp "$LOG_DIR"/*.log "$ART/" 2>/dev/null || true
  cat > "$ART/latest-build.json" <<EOF
{"host":"$HOST","profile":"$PROFILE","stamp":"$STAMP","gui":"$GUI_BUNDLE","e2e":$([ "$SKIP_E2E" -eq 0 ] && echo true || echo false),"tests":$([ "$SKIP_TESTS" -eq 0 ] && echo true || echo false)}
EOF
  say "    $ART"
  say "    $DIST"
else
  section "[7/7] 跳过回传产物"
fi

END=$(date +%s)
say ""
say "macOS 构建成功：$HOST ($PROFILE)，耗时 $((END - START))s"
[ -n "$GUI_BUNDLE" ] && say "GUI：$ART/$(basename "$GUI_BUNDLE")"
say "日志：$LOG_DIR"
