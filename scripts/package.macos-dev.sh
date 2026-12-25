#!/usr/bin/env bash
# macOS 本地开发用 TaroMesh.app 组装（Release 二进制 + 内嵌 System Extension）。
#
# 与 scripts/package.macos.sh（Developer ID 分发）的区别：
#   * 用 Apple Development 证书 + Xcode 自动生成的 development profile 签名；
#   * NE 走开发 profile（packet-tunnel-provider，不带 -systemextension）；
#   * 不公证、不生成 DMG，只产出一个可以拖进 /Applications 直接跑、
#     删除 App 即可清理的本地测试包。
#
# 两条调用路径共用本脚本：
#   1. Xcode：打开 ios/xcode/TaroMeshNE.xcodeproj，选 scheme TaroMeshApp，Build。
#      Xcode 先构建 TaroMeshHost/TaroMeshNE，然后把 $BUILT_PRODUCTS_DIR 传进来；
#   2. 远程：bash scripts/build.macos-app.sh --dev（开发机经 SSH 驱动 Mac）。
#
# 输出：$TAROMESH_APP_OUTPUT_DIR/TaroMesh.app（默认 ~/taromesh-dist/TaroMesh.app）。
#
# 常用环境变量：
#   TAROMESH_SRC                 源码目录（默认脚本所在仓库根）
#   TAROMESH_APP_OUTPUT_DIR      输出目录（默认 ~/taromesh-dist）
#   TAROMESH_SIGN_IDENTITY       必填：你的 Apple 开发签名身份
#                                （security find-identity -v -p codesigning）
#   TAROMESH_KEYCHAIN_PASSWORD   SSH 构建时用于解锁 login keychain（GUI 会话可省略）
#   TAROMESH_SIGNAL_URL          默认 wss://198.18.18.5:8081/ws
#   TAROMESH_RDP_PASSWORD        写入配置的 RDP 密码（可选）
#   TAROMESH_CA_FILE             dev-ca.crt；默认自动查找（dist/、旧产物 zip）
#   TAROMESH_SKIP_RUST_BUILD=1   跳过 cargo 构建
#   TAROMESH_SKIP_GUI_BUILD=1    跳过 pnpm tauri build
#   TAROMESH_XCODE_PRODUCTS_DIR  Xcode aggregate 传入的 $BUILT_PRODUCTS_DIR
#   TAROMESH_NE_DERIVED          独立构建 NE 时的 DerivedData（默认 ~/taromesh-ne-build）
set -euo pipefail

# Xcode（Cmd+B）会把 SDKROOT/ARCHS/PLATFORM_NAME 等构建变量传给子进程，
# 使 cargo / cc 的指纹与普通命令行构建不同，导致每次从 Xcode 打包都全量
# 重编 Tauri/Rust（实测多花 10+ 分钟）。进入打包流程前清掉它们；真正需要
# 交叉编译的参数由脚本自己显式传（HOST_ARCH / xcodebuild ARCHS）。
unset SDKROOT MACOSX_DEPLOYMENT_TARGET ARCHS VALID_ARCHS ARCHS_STANDARD \
  CARGO_TARGET_DIR CARGO_BUILD_TARGET RUSTFLAGS PLATFORM_NAME \
  CONFIGURATION EFFECTIVE_PLATFORM_NAME
SRC="${TAROMESH_SRC:-$(cd "$(dirname "$0")/.." && pwd)}"
OUT="${TAROMESH_APP_OUTPUT_DIR:-$HOME/taromesh-dist}"
IDENTITY="${TAROMESH_SIGN_IDENTITY:-}"
SIGNAL_URL="${TAROMESH_SIGNAL_URL:-wss://ws.taromesh.com/ws}"
RDP_PASSWORD="${TAROMESH_RDP_PASSWORD:-}"
NE_DERIVED="${TAROMESH_NE_DERIVED:-$HOME/taromesh-ne-build}"
HOST_ARCH="$(uname -m)"
DEV_ENTITLEMENTS="$SRC/ios/xcode/TaroMeshApp.dev.entitlements"
NE_DEV_ENTITLEMENTS="$SRC/ios/xcode/TaroMeshNE/TaroMeshNE.dev.entitlements"
APP_SRC="$SRC/client-gui/src-tauri/target/release/bundle/macos/TaroMesh.app"
STAGE="$OUT/TaroMesh.app"
# 本地开发用 App Extension；同时兼容分发路线的 System Extension。
NE_BUNDLE_NAME="TaroMeshNE.appex"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/taromesh-dev-app.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT

find_ne_product() {
  local dir="$1"
  if [ -d "$dir/$NE_BUNDLE_NAME" ]; then
    printf '%s\n' "$dir/$NE_BUNDLE_NAME"
    return 0
  fi
  find "$dir" -maxdepth 1 \( -name '*.appex' -o -name '*.systemextension' \) -print -quit 2>/dev/null
}

say() { printf '\n== %s\n' "$*"; }
die() { printf '错误：%s\n' "$*" >&2; exit 1; }

[ -n "$IDENTITY" ] || die "未设置 TAROMESH_SIGN_IDENTITY；请先用 security find-identity -v -p codesigning 找到你的 Apple 开发签名身份，再通过环境变量传入"

say "检查环境"
for tool in cargo node pnpm xcrun xcodebuild codesign ditto python3 unzip; do
  command -v "$tool" >/dev/null || die "缺少命令：$tool"
done
[ -f "$SRC/client-gui/config.default.ini" ] || die "找不到 config.default.ini"
[ -f "$DEV_ENTITLEMENTS" ] || die "找不到 $DEV_ENTITLEMENTS"
[ -f "$SRC/ios/xcode/NEHelper/NEHelper.swift" ] || die "找不到 NEHelper.swift"

# SSH 会话的 login keychain 默认是锁的；Xcode GUI 会话已解锁，不需要。
if [ -n "${TAROMESH_KEYCHAIN_PASSWORD:-}" ]; then
  keychain="$HOME/Library/Keychains/login.keychain-db"
  security unlock-keychain -p "$TAROMESH_KEYCHAIN_PASSWORD" "$keychain" >/dev/null 2>&1 || true
  security set-key-partition-list -S apple-tool:,apple:,codesign: -s \
    -k "$TAROMESH_KEYCHAIN_PASSWORD" "$keychain" >/dev/null 2>&1 || true
fi
security find-identity -v -p codesigning >"$TMP/identities.txt" 2>/dev/null || true
grep -q "$IDENTITY" "$TMP/identities.txt" \
  || die "钥匙串里没有签名身份：$IDENTITY"
mkdir -p "$OUT"

if [ "${TAROMESH_SKIP_RUST_BUILD:-0}" != "1" ]; then
  say "编译 Rust（release）"
  cd "$SRC"
  cargo build --workspace --bins --release
  cargo build -p client --features server --bin clientd --release
  cargo build -p client --bin rdp-probe --release
  # 键鼠注入助手（macOS 被控端；appex 自身没有辅助功能授权）
  cargo build -p rdp --features host --bin taromesh-input --release
  cargo build -p client --features update --bin taromesh-updater --release
else
  say "跳过 Rust 构建"
fi
for bin in client clientd ipc-probe rdp-probe service-installer taromesh-tray taromesh-input taromesh-updater; do
  [ -x "$SRC/target/release/$bin" ] || die "缺少 release 二进制：target/release/$bin"
done
[ -f "$SRC/target/release/libclient.a" ] || die "缺少 target/release/libclient.a（NE 链接用）"

if [ "${TAROMESH_SKIP_GUI_BUILD:-0}" != "1" ]; then
  say "构建 Tauri GUI（release）"
  cd "$SRC"
  pnpm --dir client-gui install --frozen-lockfile
  pnpm --dir client-gui tauri build --bundles app
else
  say "跳过 Tauri GUI 构建"
fi
[ -d "$APP_SRC" ] || die "找不到 Tauri App：$APP_SRC"

# ---------- NE 与开发 profile ----------

if [ -n "${TAROMESH_XCODE_PRODUCTS_DIR:-}" ]; then
  say "使用 Xcode 构建产物（$TAROMESH_XCODE_PRODUCTS_DIR）"
  NE_PRODUCT="$(find_ne_product "$TAROMESH_XCODE_PRODUCTS_DIR")"
  HOST_PROFILE="$TAROMESH_XCODE_PRODUCTS_DIR/TaroMeshHost.app/Contents/embedded.provisionprofile"
else
  say "生成 Xcode 工程并编译 TaroMeshHost/TaroMeshNE（Release）"
  cd "$SRC/ios/xcode"
  xcodegen generate
  rm -rf "$NE_DERIVED"
  xcodebuild \
    -project TaroMeshNE.xcodeproj \
    -scheme TaroMeshHost \
    -configuration Release \
    -sdk macosx \
    -derivedDataPath "$NE_DERIVED" \
    ARCHS="$HOST_ARCH" ONLY_ACTIVE_ARCH=YES \
    build >"$TMP/xcodebuild.log" 2>&1 \
    || { tail -60 "$TMP/xcodebuild.log" >&2; die "xcodebuild 失败（完整日志：$TMP/xcodebuild.log）"; }
  NE_PRODUCT="$(find_ne_product "$NE_DERIVED/Build/Products/Release")"
  HOST_PROFILE="$NE_DERIVED/Build/Products/Release/TaroMeshHost.app/Contents/embedded.provisionprofile"
fi
[ -d "$NE_PRODUCT" ] || die "NE 构建产物不存在：$NE_PRODUCT"
[ -f "$HOST_PROFILE" ] || die "宿主 provisioning profile 不存在：$HOST_PROFILE"

profile_has() {
  local profile="$1" needle="$2"
  [ -f "$profile" ] || { echo "  profile 不存在：$profile" >&2; return 1; }
  if ! security cms -D -i "$profile" >"$TMP/profile.plist" 2>"$TMP/profile.err"; then
    echo "  security cms 解码失败（$profile）：$(cat "$TMP/profile.err")" >&2
    return 1
  fi
  # 注意：不要写成 `plutil -p ... | grep -q`。脚本开了 pipefail，
  # grep -q 找到后提前退出会让 plutil 收到 SIGPIPE，整条管道被误判为失败。
  if ! plutil -p "$TMP/profile.plist" >"$TMP/profile.txt" 2>"$TMP/plutil.err"; then
    echo "  plutil 解析失败（$profile）：$(cat "$TMP/plutil.err")" >&2
    return 1
  fi
  if ! grep -q "$needle" "$TMP/profile.txt"; then
    echo "  profile 不含 $needle（$profile）" >&2
    head -c 400 "$TMP/profile.txt" >&2 || true
    echo >&2
    return 1
  fi
}
profile_has "$HOST_PROFILE" "com.apple.developer.networking.networkextension" \
  || die "com.taromesh.client 的开发 profile 不含 Network Extension；请在 developer.apple.com 给该 App ID 勾回 Network Extension（Packet Tunnel）并重新生成 profile"
profile_has "$NE_PRODUCT/Contents/embedded.provisionprofile" "com.apple.developer.networking.networkextension" \
  || die "com.taromesh.client.ne 的开发 profile 不含 Network Extension；请确认 App ID 的 Network Extension 能力已开启"

# 如果 NE 没有签名（例如手动 CODE_SIGNING_ALLOWED=NO），用开发 profile 补签。
if ! codesign -dv "$NE_PRODUCT" >/dev/null 2>&1; then
  say "补签 TaroMeshNE.systemextension（开发 profile）"
  NE_PROFILE="$NE_PRODUCT/Contents/embedded.provisionprofile"
  [ -f "$NE_PROFILE" ] || die "NE 未签名且没有内嵌 profile，无法补签"
  codesign --force --options runtime --timestamp=none \
    --entitlements "$NE_DEV_ENTITLEMENTS" --sign "$IDENTITY" "$NE_PRODUCT"
fi
codesign --verify --strict "$NE_PRODUCT" || die "TaroMeshNE 签名校验失败"
[ -f "$NE_PRODUCT/Contents/embedded.provisionprofile" ] \
  || die "TaroMeshNE 缺少 embedded.provisionprofile"

# ---------- 辅助 dylib ----------

say "编译 libTaroMeshNEHelper.dylib"
HELPER_DIR="$SRC/target/nehelper"
mkdir -p "$HELPER_DIR"
xcrun --sdk macosx swiftc -O -target "$HOST_ARCH-apple-macos12.0" \
  -framework NetworkExtension -framework SystemExtensions \
  -Xlinker -rpath -Xlinker /usr/lib/swift \
  -emit-library -o "$HELPER_DIR/libTaroMeshNEHelper.dylib" \
  "$SRC/ios/xcode/NEHelper/NEHelper.swift"
codesign --force --options runtime --timestamp=none --sign "$IDENTITY" \
  "$HELPER_DIR/libTaroMeshNEHelper.dylib"
codesign --verify --strict "$HELPER_DIR/libTaroMeshNEHelper.dylib"

# 菜单栏托盘（独立进程，GUI 退出后仍保留图标与后台服务）。
say "编译 taromesh-tray（macOS 菜单栏托盘）"
xcrun --sdk macosx swiftc -O -target "$HOST_ARCH-apple-macos12.0"   -framework AppKit   -o "$HELPER_DIR/taromesh-tray" "$SRC/ios/xcode/TrayHelper/Tray.swift"
# 托盘不能带受限 entitlements（Network Extension / App Groups）：辅助可执行
# 文件没有内嵌 provisioning profile，内核会以 “restricted entitlements”
# 直接杀掉。托盘只负责图标/拉起 GUI；停隧道由 `client-gui --ne-stop` 做。
codesign --force --options runtime --timestamp=none --sign "$IDENTITY"   "$HELPER_DIR/taromesh-tray"
codesign --verify --strict "$HELPER_DIR/taromesh-tray"

# ---------- CA ----------

find_ca() {
  if [ -n "${TAROMESH_CA_FILE:-}" ]; then
    [ -f "$TAROMESH_CA_FILE" ] && { printf '%s\n' "$TAROMESH_CA_FILE"; return 0; }
    return 1
  fi
  local candidate
  for candidate in \
    "$SRC/dist/web-server/certs/dev-ca.crt" \
    "$SRC/client-gui/dist/taromesh/service/certs/dev-ca.crt" \
    "$HOME/Applications/TaroMesh.app/Contents/Resources/taromesh/service/certs/dev-ca.crt" \
    "$HOME/Applications/TaroMesh.app/Contents/MacOS/service/certs/dev-ca.crt"; do
    [ -f "$candidate" ] && { printf '%s\n' "$candidate"; return 0; }
  done
  # 复用上一次打包的产物（本机第一次跑时 dist/ 往往还没生成）。
  local zip member
  for zip in $(ls -t "$HOME"/taromesh-dist/TaroMesh-*.zip 2>/dev/null); do
    member="$(unzip -Z1 "$zip" 2>/dev/null | grep -m1 'service/certs/dev-ca.crt$' || true)"
    [ -n "$member" ] || continue
    unzip -p "$zip" "$member" >"$TMP/dev-ca.crt" 2>/dev/null || continue
    [ -s "$TMP/dev-ca.crt" ] && { printf '%s\n' "$TMP/dev-ca.crt"; return 0; }
  done
  return 1
}
CA_FILE="$(find_ca)" || die "找不到 dev-ca.crt；请设置 TAROMESH_CA_FILE（或先跑一次带证书的构建）"
say "使用 CA：$CA_FILE"

# ---------- 组装 ----------

say "组装 $STAGE"
rm -rf "$STAGE"
ditto "$APP_SRC" "$STAGE"
RES="$STAGE/Contents/Resources/taromesh"
SERVICE="$RES/service"
mkdir -p "$SERVICE/certs" "$SERVICE/rdp-shared" \
         "$STAGE/Contents/Frameworks"
for bin in client clientd ipc-probe rdp-probe service-installer taromesh-tray taromesh-input; do
  cp "$SRC/target/release/$bin" "$SERVICE/$bin"
  chmod +x "$SERVICE/$bin"
done
cp "$SRC/target/release/taromesh-updater" "$RES/taromesh-updater"
chmod +x "$RES/taromesh-updater"
cp "$CA_FILE" "$SERVICE/certs/dev-ca.crt"
# 菜单栏图标（模板图，跟随深浅色）+ 托盘可执行文件。
cp "$SRC/client-gui/src-tauri/icons/tray-template.png" "$RES/tray-template.png"
# 托盘是嵌套的独立 App（有自己的 bundle id），放在 Contents/Library/LoginItems。
TRAY_APP="$STAGE/Contents/Library/LoginItems/TaroMeshTray.app"
mkdir -p "$TRAY_APP/Contents/MacOS"
cp "$HELPER_DIR/taromesh-tray" "$TRAY_APP/Contents/MacOS/taromesh-tray"
chmod +x "$TRAY_APP/Contents/MacOS/taromesh-tray"
cp "$SRC/ios/xcode/TrayHelper/Info.plist" "$TRAY_APP/Contents/Info.plist"

python3 - "$SRC/client-gui/config.default.ini" "$RES/config.ini" "$SIGNAL_URL" "$RDP_PASSWORD" <<'PY'
import re, sys
src, dst, signal, rdp_pw = sys.argv[1:5]
text = open(src, encoding="utf-8").read()
text = re.sub(r"(?m)^signal=.*$", f"signal={signal}", text)
text = re.sub(r"(?m)^signal_ca_file=.*$", "signal_ca_file=certs/dev-ca.crt", text)
text = re.sub(r"(?m)^node_id=.*$", "node_id=", text)
text = re.sub(r"(?m)^user_token=.*$", "user_token=", text)
if rdp_pw:
    text = re.sub(r"(?m)^password=.*$", f"password={rdp_pw}", text, count=1)
open(dst, "w", encoding="utf-8").write(text)
PY

case "$(basename "$NE_PRODUCT")" in
  *.appex)
    mkdir -p "$STAGE/Contents/PlugIns"
    ditto "$NE_PRODUCT" "$STAGE/Contents/PlugIns/$(basename "$NE_PRODUCT")"
    ;;
  *)
    mkdir -p "$STAGE/Contents/Library/SystemExtensions"
    ditto "$NE_PRODUCT" "$STAGE/Contents/Library/SystemExtensions/$(basename "$NE_PRODUCT")"
    ;;
esac
cp "$HELPER_DIR/libTaroMeshNEHelper.dylib" "$STAGE/Contents/Frameworks/libTaroMeshNEHelper.dylib"
cp "$HOST_PROFILE" "$STAGE/Contents/embedded.provisionprofile"

# 系统扩展审批提示文案（非必需，但首次激活时系统设置会显示）。
/usr/libexec/PlistBuddy -c \
  "Add :NSSystemExtensionUsageDescription string 'TaroMesh 使用系统网络扩展提供组网隧道。'" \
  "$STAGE/Contents/Info.plist" >/dev/null 2>&1 || true


# ---------- 签名（由内到外） ----------

say "签名"
for bin in "$SERVICE"/*; do
  [ -f "$bin" ] && [ -x "$bin" ] || continue
  codesign --force --options runtime --timestamp=none --sign "$IDENTITY" "$bin"
done
if [ -f "$RES/taromesh-updater" ]; then
  codesign --force --options runtime --timestamp=none --sign "$IDENTITY" "$RES/taromesh-updater"
fi
codesign --force --options runtime --timestamp=none --sign "$IDENTITY" \
  "$STAGE/Contents/MacOS/client-gui"
# 托盘使用普通签名（受限 entitlements 的辅助可执行文件必须有内嵌
# profile，否则内核直接拒绝；隧道操作交给 `client-gui --ne-stop`）。
codesign --force --options runtime --timestamp=none --sign "$IDENTITY" \
  "$STAGE/Contents/Library/LoginItems/TaroMeshTray.app"
codesign --force --options runtime --timestamp=none --sign "$IDENTITY" \
  "$STAGE/Contents/Frameworks/libTaroMeshNEHelper.dylib"
codesign --force --options runtime --timestamp=none \
  --entitlements "$DEV_ENTITLEMENTS" --sign "$IDENTITY" "$STAGE"

say "校验"
codesign --verify --deep --strict --verbose=2 "$STAGE"
codesign -d --entitlements :- "$STAGE" 2>/dev/null | grep -E \
  "system-extension|packet-tunnel|group.com.taromesh" || true
codesign -dv "$STAGE" 2>&1 | grep -E "Identifier|TeamIdentifier|Authority=|Timestamp"

# Xcode aggregate 构建：把最终包也放到 BUILT_PRODUCTS_DIR，方便在 Xcode
# 的 Products 里直接看到。
if [ -n "${TAROMESH_XCODE_PRODUCTS_DIR:-}" ]; then
  if [ "$(cd "$TAROMESH_XCODE_PRODUCTS_DIR" && pwd)" != "$(cd "$OUT" && pwd)" ]; then
    rm -rf "$TAROMESH_XCODE_PRODUCTS_DIR/TaroMesh.app"
    ditto "$STAGE" "$TAROMESH_XCODE_PRODUCTS_DIR/TaroMesh.app"
  fi
fi

# 保留可执行位/扩展属性的 zip：从 Windows/NTFS 回传的 .app 目录会丢
# 可执行位（launchd 报 spawn failed），分发/回传一律用这个 zip。
ZIP="$OUT/TaroMesh-$(date +%Y%m%d-%H%M%S).zip"
ditto -c -k --keepParent "$STAGE" "$ZIP"

# dmg 绿色安装包（默认生成；TAROMESH_DMG=0 跳过）。与 dist 分发包同构：
# 卷名 TaroMesh、内含 TaroMesh.app + /Applications 软链，UDZO 压缩。
if [ "${TAROMESH_DMG:-1}" = "1" ]; then
  say "生成 dmg 安装镜像"
  DMG="$OUT/TaroMesh-$(date +%Y%m%d-%H%M%S).dmg"
  DMG_STAGING="$(mktemp -d "${TMPDIR:-/tmp}/taromesh-dev-dmg.XXXXXX")"
  mkdir -p "$DMG_STAGING/TaroMesh"
  ditto "$STAGE" "$DMG_STAGING/TaroMesh/TaroMesh.app"
  ln -s /Applications "$DMG_STAGING/TaroMesh/Applications"
  hdiutil create -volname "TaroMesh" -srcfolder "$DMG_STAGING/TaroMesh" \
    -ov -format UDZO "$DMG"
  rm -rf "$DMG_STAGING"
  say "  dmg: $DMG"
fi

say "完成"
printf '  TaroMesh.app: %s\n' "$STAGE"
printf '  Zip:        %s\n' "$ZIP"
if [ "${TAROMESH_DMG:-1}" = "1" ] && [ -n "${DMG:-}" ]; then
  printf '  dmg:        %s\n' "$DMG"
fi
printf '  安装：拖到 /Applications（或 open "%s"）\n' "$STAGE"
printf '  卸载：退出 App，把 TaroMesh.app 拖到废纸篓；彻底清理运行 scripts/uninstall.macos.sh\n'
