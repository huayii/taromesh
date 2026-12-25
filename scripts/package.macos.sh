#!/usr/bin/env bash
# macOS 分发包组装 / 签名 / （可选）公证（在 Mac 上执行）。
#
# 前置：先在开发机跑过 `bash scripts/build.macos.sh --release`，Mac 的
#       ~/taromesh-macos 里已有 release 产物；本脚本负责：
#         1. 生成 xcodegen 工程（entitlements/Info.plist 会被同步脚本清掉）；
#         2. **无签名**编译 TaroMeshNE.systemextension（避免自动签名把
#            Developer ID 换成 Apple Development）；
#         3. 用 Developer ID + 各自的 provisioning profile 手动签名 NE；
#         4. 把 Rust release 二进制 + config + CA 装进 TaroMesh.app；
#         5. 嵌入 NE、App profile，并由内到外 codesign（hardened runtime）；
#         6. 可选：notarytool 公证 + stapler。
#
# 用法（Mac 上）：
#   # 本地冒烟（没有 Developer ID profile 时）：ad-hoc 签，NE 不能正式激活
#   TAROMESH_ALLOW_ADHOC=1 bash scripts/package.macos.sh
#
#   # 正式分发（先在开发者后台下载两个 Developer ID provisioning profile）
#   TAROMESH_NE_PROFILE_FILE=~/taromesh-profiles/TaroMeshNE.provisionprofile \
#   TAROMESH_APP_PROFILE_FILE=~/taromesh-profiles/TaroMeshClient.provisionprofile \
#   TAROMESH_NOTARY_PROFILE=taromesh-notary \
#   bash scripts/package.macos.sh
#
# 常用环境变量：
#   TAROMESH_SRC             源码目录（默认 ~/taromesh-macos）
#   TAROMESH_DIST_DIR        输出目录（默认 ~/taromesh-dist）
#   TAROMESH_SIGN_IDENTITY   必填：你的 Developer ID Application 签名身份
#   TAROMESH_TEAM_ID         必填：你的 Apple Developer Team ID
#   TAROMESH_SIGNAL_URL      默认 wss://ws.taromesh.com/ws
#   TAROMESH_CA_FILE         dev-ca.crt 路径（默认自动查找）
#   TAROMESH_RDP_PASSWORD    留空 = 首次启动随机生成
#   TAROMESH_NE_DERIVED      NE 的 derivedData（默认 ~/taromesh-ne-build）
#   TAROMESH_NE_PROFILE_FILE     NE 的 Developer ID provisioning profile
#   TAROMESH_APP_PROFILE_FILE    宿主 App 的 Developer ID provisioning profile
#   TAROMESH_ALLOW_ADHOC=1   没有 profile 时允许 ad-hoc 签名（仅本地测试）
#   TAROMESH_NOTARY_PROFILE  notarytool keychain profile；设置后才提交公证
#   TAROMESH_SKIP_NE_BUILD=1 复用已构建的 NE（调试用）
set -euo pipefail

SRC="${TAROMESH_SRC:-$HOME/taromesh-macos}"

# 版本号单一真源：仓库副本上的非 Rust 清单同步（幂等；node 缺失时告警）。
if command -v node >/dev/null 2>&1 && [ -f "$SRC/scripts/sync-version.mjs" ]; then
  node "$SRC/scripts/sync-version.mjs"
else
  echo "警告: 未找到 node，跳过版本号同步（Tauri 版本可能漂移）" >&2
fi

DIST="${TAROMESH_DIST_DIR:-$HOME/taromesh-dist}"
SIGN_IDENTITY="${TAROMESH_SIGN_IDENTITY:-}"
TEAM_ID="${TAROMESH_TEAM_ID:-}"
SIGNAL_URL="${TAROMESH_SIGNAL_URL:-wss://ws.taromesh.com/ws}"
NE_DERIVED="${TAROMESH_NE_DERIVED:-$HOME/taromesh-ne-build}"
RDP_PASSWORD="${TAROMESH_RDP_PASSWORD:-}"
NE_PROFILE="${TAROMESH_NE_PROFILE_FILE:-}"
APP_PROFILE="${TAROMESH_APP_PROFILE_FILE:-}"
ALLOW_ADHOC="${TAROMESH_ALLOW_ADHOC:-0}"
NOTARY_PROFILE="${TAROMESH_NOTARY_PROFILE:-}"
SKIP_NE_BUILD="${TAROMESH_SKIP_NE_BUILD:-0}"
if [ -n "${TAROMESH_XCODEGEN:-}" ]; then
  XCODEGEN="$TAROMESH_XCODEGEN"
elif command -v xcodegen >/dev/null 2>&1; then
  # Apple Silicon 的 Homebrew 在 /opt/homebrew/bin，CI 与本地都不能写死路径。
  XCODEGEN="$(command -v xcodegen)"
else
  XCODEGEN="/usr/local/bin/xcodegen"
fi
# Rust 静态库是本机架构（Intel = x86_64，Apple Silicon = arm64）。Xcode 的
# Release 默认按通用二进制（arm64 + x86_64）链接，会因缺少另一架构的
# libclient.a 而失败；这里只编译宿主架构。
HOST_ARCH="$(uname -m)"

APP_SRC="$SRC/client-gui/src-tauri/target/release/bundle/macos/TaroMesh.app"
STAGE="$DIST/TaroMesh.app"
ENTITLEMENTS="$SRC/ios/xcode/TaroMeshApp.entitlements"
# 分发签名用带 -systemextension 的 Developer ID entitlements；本地开发
# 用 project.yml 生成的 TaroMeshNE.entitlements（不带后缀，见 dev 脚本）。
NE_ENTITLEMENTS="$SRC/ios/xcode/TaroMeshNE/TaroMeshNE.dist.entitlements"
NE_APP="$NE_DERIVED/Build/Products/Release/TaroMeshHost.app"

say() { printf '\n== %s\n' "$*"; }
die() { printf '错误：%s\n' "$*" >&2; exit 1; }

say "检查输入"
[ -d "$APP_SRC" ] || die "找不到 Tauri App：${APP_SRC}（先跑 build.macos.sh --release）"
[ -f "$ENTITLEMENTS" ] || die "找不到 App entitlements：$ENTITLEMENTS"
[ -f "$SRC/client-gui/config.default.ini" ] || die "找不到 config.default.ini"
for bin in client clientd ipc-probe rdp-probe service-installer taromesh-tray taromesh-input taromesh-updater; do
  [ -x "$SRC/target/release/$bin" ] || die "缺少 release 二进制：$SRC/target/release/$bin"
done
[ -f "$SRC/target/release/libclient.a" ] || die "缺少 libclient.a（先 cargo build -p client --lib --release）"

if [ "$ALLOW_ADHOC" != "1" ]; then
  [ -n "$SIGN_IDENTITY" ] || die "未设置 TAROMESH_SIGN_IDENTITY；请先用 security find-identity -v -p codesigning 找到你的 Developer ID Application 身份"
  [ -n "$TEAM_ID" ] || die "未设置 TAROMESH_TEAM_ID（Apple Developer Team ID）"
fi

if [ -n "$NE_PROFILE" ]; then
  [ -f "$NE_PROFILE" ] || die "NE profile 不存在：$NE_PROFILE"
fi
if [ -n "$APP_PROFILE" ]; then
  [ -f "$APP_PROFILE" ] || die "App profile 不存在：$APP_PROFILE"
fi
if [ -z "$NE_PROFILE" ] || [ -z "$APP_PROFILE" ]; then
  [ "$ALLOW_ADHOC" = "1" ] || die "缺少 Developer ID profile：请设置 TAROMESH_NE_PROFILE_FILE / TAROMESH_APP_PROFILE_FILE；本地测试可用 TAROMESH_ALLOW_ADHOC=1"
  say "警告：使用 ad-hoc 签名（仅本地测试；系统扩展无法正式激活/分发）"
  SIGN_IDENTITY="-"
fi

# 启动时 taskgated 会校验「签名里的 entitlements ⊆ 内嵌 profile」。旧版
# TaroMeshClientProfile 没有 system-extension.install，即使 codesign/spctl/
# 公证全通过，安装后仍会被 amfid 以“No matching profile found”直接 SIGKILL。
check_profile_entitlements() {
  local label="$1" profile="$2"
  shift 2
  local decoded
  decoded="$(mktemp)"
  if ! security cms -D -i "$profile" > "$decoded" 2>/dev/null; then
    rm -f "$decoded"
    die "$label 的 provisioning profile 无法解码：$profile"
  fi
  for key in "$@"; do
    # 键名本身含点（com.apple.…），plutil 的 keypath 会按点拆分，改用 PlistBuddy 的冒号路径。
    if ! /usr/libexec/PlistBuddy -c "Print :Entitlements:$key" "$decoded" >/dev/null 2>&1; then
      rm -f "$decoded"
      die "$label profile 缺少权限 $key：$profile（请使用 2026-12-23 之后重新生成的 Developer ID profile，例如 TaroMeshClientDevID20261223 / TaroMeshNEDevID20261223）"
    fi
  done
  rm -f "$decoded"
}
if [ "$ALLOW_ADHOC" != "1" ]; then
  check_profile_entitlements "NE" "$NE_PROFILE" \
    com.apple.developer.networking.networkextension com.apple.security.application-groups
  check_profile_entitlements "App" "$APP_PROFILE" \
    com.apple.developer.system-extension.install com.apple.developer.networking.networkextension com.apple.security.application-groups
fi

# CA：优先显式指定，其次源码里的 dist（gitignore，开发机上生成），最后复用
# 已安装 App 里的证书。
if [ -z "${TAROMESH_CA_FILE:-}" ]; then
  for candidate in \
    "$SRC/certs/dev-ca.crt" \
    "$SRC/dist/web-server/certs/dev-ca.crt" \
    "$HOME/Applications/TaroMesh.app/Contents/MacOS/service/certs/dev-ca.crt"; do
    if [ -f "$candidate" ]; then TAROMESH_CA_FILE="$candidate"; break; fi
  done
fi
[ -n "${TAROMESH_CA_FILE:-}" ] && [ -f "$TAROMESH_CA_FILE" ] || die "找不到 dev-ca.crt；用 TAROMESH_CA_FILE 指定"
CA_FILE="$TAROMESH_CA_FILE"

say "生成 Xcode 工程（${XCODEGEN}）"
[ -x "$XCODEGEN" ] || die "找不到 xcodegen：${XCODEGEN}（brew install xcodegen 或在 TAROMESH_XCODEGEN 指定）"
( cd "$SRC/ios/xcode" && "$XCODEGEN" generate )
[ -f "$NE_ENTITLEMENTS" ] || die "xcodegen 未生成 NE entitlements：$NE_ENTITLEMENTS"

say "无签名编译 TaroMeshNE（Release）"
if [ "$SKIP_NE_BUILD" != "1" ]; then
  rm -rf "$NE_DERIVED"
  ( cd "$SRC" && xcodebuild \
      -project ios/xcode/TaroMeshNE.xcodeproj \
      -scheme TaroMeshHost \
      -configuration Release \
      -sdk macosx \
      -derivedDataPath "$NE_DERIVED" \
      ARCHS="$HOST_ARCH" ONLY_ACTIVE_ARCH=YES \
      CODE_SIGNING_ALLOWED=NO \
      build )
fi
# 分发版必须使用 System Extension（.systemextension），嵌入
# Contents/Library/SystemExtensions。App Extension（.appex）与当前 Developer ID
# profile 中的 packet-tunnel-provider-systemextension 不匹配，系统会拒绝加载。
NE="$(find "$NE_APP/Contents/Library/SystemExtensions" -maxdepth 1 -name '*.systemextension' -print -quit 2>/dev/null || true)"
[ -n "$NE" ] && [ -d "$NE" ] || die "NE 构建产物不存在：$NE_APP/Contents/Library/SystemExtensions/*.systemextension（App Extension .appex 不能用于分发）"
[ "$(basename "$NE")" = "com.taromesh.client.ne.systemextension" ] \
  || die "System Extension 文件名必须是 com.taromesh.client.ne.systemextension（当前：$(basename "$NE")）"
NE_DEST="$STAGE/Contents/Library/SystemExtensions"

say "校验 NE 链接的是静态 libclient.a"
# Cargo 同时产出 libclient.a 与 libclient.dylib；`-lclient` 会优先选 dylib，
# 把构建机的绝对路径写进 TaroMeshNE，目标机启动扩展时直接 dyld 失败。
NE_EXEC="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$NE/Contents/Info.plist")"
NE_BIN="$NE/Contents/MacOS/$NE_EXEC"
[ -x "$NE_BIN" ] || die "NE 可执行文件不存在：$NE_BIN"
if otool -L "$NE_BIN" | grep -q "libclient.dylib"; then
  die "System Extension 动态链接了 libclient.dylib：$(otool -L "$NE_BIN" | grep libclient)"
fi

# NetworkExtension 要求 NEMachServiceName 以 App Group（group.com.taromesh）
# 为前缀；用 Team ID 会通过初步查找，但在 validating_by_category 被拒（error 9）。
if [ -n "$TEAM_ID" ]; then
  python3 - "$NE/Contents/Info.plist" <<'PY'
import plistlib, sys
path = sys.argv[1]
with open(path, "rb") as f:
    data = plistlib.load(f)
ne = data.setdefault("NetworkExtension", {})
ne["NEMachServiceName"] = "group.com.taromesh.com.taromesh.client.ne"
with open(path, "wb") as f:
    plistlib.dump(data, f)
PY
fi

say "签名 TaroMeshNE"
if [ "$SIGN_IDENTITY" = "-" ]; then
  codesign --force --timestamp=none \
    --entitlements "$NE_ENTITLEMENTS" --sign - "$NE"
else
  cp "$NE_PROFILE" "$NE/Contents/embedded.provisionprofile"
  codesign --force --options runtime --timestamp \
    --entitlements "$NE_ENTITLEMENTS" --sign "$SIGN_IDENTITY" "$NE"
fi
codesign --verify --strict --verbose=2 "$NE"
codesign -d --entitlements :- "$NE" >/tmp/taromesh-ne-entitlements.plist 2>/dev/null || true
grep -q "packet-tunnel-provider-systemextension" /tmp/taromesh-ne-entitlements.plist \
  || die "NE 缺少 packet-tunnel-provider-systemextension entitlement"
grep -q "group.com.taromesh" /tmp/taromesh-ne-entitlements.plist \
  || die "NE 缺少 App Group entitlement"

say "编译 libTaroMeshNEHelper.dylib"
# ne_bridge::available() 通过 dlopen 加载这个 Swift 辅助库来判断
# "这是带 NE 的 macOS 构建"。dev 打包脚本一直有这一步，但 dist 路线
# 以前漏了——导致正式 dmg 里 GUI 启动时 ne_mode=false，NE 隧道、托盘、
# 运行目录全部不初始化（"打开弹不出界面/右键菜单不对"的根因之一）。
HELPER_DIR="$SRC/target/nehelper"
mkdir -p "$HELPER_DIR"
xcrun --sdk macosx swiftc -O -target "$HOST_ARCH-apple-macos12.0" \
  -framework NetworkExtension -framework SystemExtensions \
  -Xlinker -rpath -Xlinker /usr/lib/swift \
  -emit-library -o "$HELPER_DIR/libTaroMeshNEHelper.dylib" \
  "$SRC/ios/xcode/NEHelper/NEHelper.swift"

say "组装绿色包（${STAGE}）"
rm -rf "$STAGE"
ditto "$APP_SRC" "$STAGE"
# System Extension 激活要求宿主 App 的 Info.plist 带用途说明。
python3 - "$STAGE/Contents/Info.plist" <<'PY'
import plistlib, sys
path = sys.argv[1]
with open(path, "rb") as f:
    data = plistlib.load(f)
data.setdefault(
    "NSSystemExtensionUsageDescription",
    "TaroMesh uses its network extension to provide the mesh VPN and intranet tunnel.",
)
with open(path, "wb") as f:
    plistlib.dump(data, f)
PY
# GUI 通过 dlopen 加载 Frameworks/libTaroMeshNEHelper.dylib（见
# client-gui/src-tauri/src/ne_bridge.rs:helper_path）。
mkdir -p "$STAGE/Contents/Frameworks"
cp "$HELPER_DIR/libTaroMeshNEHelper.dylib" "$STAGE/Contents/Frameworks/libTaroMeshNEHelper.dylib"
# 关键：Contents/MacOS 只保留 client-gui。绿色包放 Resources/taromesh，
# 首次运行由 GUI 复制到 ~/Library/Application Support/TaroMesh（见 gui_dir）。
RES_DIR="$STAGE/Contents/Resources/taromesh"
SERVICE_DIR="$RES_DIR/service"
mkdir -p "$SERVICE_DIR/certs" "$SERVICE_DIR/rdp-shared" "$NE_DEST"
rm -rf "$STAGE/Contents/PlugIns" "$STAGE/Contents/Library/SystemExtensions"
mkdir -p "$NE_DEST"
for bin in client clientd ipc-probe rdp-probe service-installer taromesh-tray taromesh-input; do
  cp "$SRC/target/release/$bin" "$SERVICE_DIR/$bin"
  chmod +x "$SERVICE_DIR/$bin"
done
cp "$SRC/target/release/taromesh-updater" "$RES_DIR/taromesh-updater"
chmod +x "$RES_DIR/taromesh-updater"
cp "$CA_FILE" "$SERVICE_DIR/certs/dev-ca.crt"

# 菜单栏托盘：GUI 的 spawn_tray() 从
# Contents/Library/LoginItems/TaroMeshTray.app/Contents/MacOS/taromesh-tray
# 拉起托盘（见 client-gui/src-tauri/lib.rs）。dev 路线一直有这个 App，
# 但 dist 路线以前只把 taromesh-tray 放进 service/，导致 GUI 拉不起托盘，
# 只剩 launchd 从 service/ 启的那个——它的 --dir 指向运行目录，「打开」
# 菜单因此找不到 App 包里的 client-gui。这里与 dev 路线对齐，补齐 LoginItems。
TRAY_APP="$STAGE/Contents/Library/LoginItems/TaroMeshTray.app"
mkdir -p "$TRAY_APP/Contents/MacOS"
cp "$SRC/target/release/taromesh-tray" "$TRAY_APP/Contents/MacOS/taromesh-tray"
chmod +x "$TRAY_APP/Contents/MacOS/taromesh-tray"
if [ -f "$SRC/ios/xcode/TrayHelper/Info.plist" ]; then
  cp "$SRC/ios/xcode/TrayHelper/Info.plist" "$TRAY_APP/Contents/Info.plist"
fi
if [ -f "$SRC/client-gui/src-tauri/icons/tray-template.png" ]; then
  cp "$SRC/client-gui/src-tauri/icons/tray-template.png" "$RES_DIR/tray-template.png"
fi

# 配置：默认配置模板 + 本次分发参数。iface 保持缺省 taromeshwg：
# macOS 上会走“内核自动分配空闲 utunN”，不会硬编码某个编号。
python3 - "$SRC/client-gui/config.default.ini" "$RES_DIR/config.ini" "$SIGNAL_URL" "$RDP_PASSWORD" <<'PY'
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

say "嵌入 TaroMeshNE 与 provisioning profile"
ditto "$NE" "$NE_DEST/$(basename "$NE")"
if [ -n "$APP_PROFILE" ]; then
  cp "$APP_PROFILE" "$STAGE/Contents/embedded.provisionprofile"
fi

say "签名（由内到外）"
for bin in "$SERVICE_DIR"/*; do
  [ -f "$bin" ] && [ -x "$bin" ] || continue
  if [ "$SIGN_IDENTITY" = "-" ]; then
    codesign --force --timestamp=none --sign - "$bin"
  else
    codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" "$bin"
  fi
done
# 更新器和 client-gui 同级（gui_dir()/taromesh-updater），随宿主 App 一起签名。
if [ -f "$RES_DIR/taromesh-updater" ]; then
  if [ "$SIGN_IDENTITY" = "-" ]; then
    codesign --force --timestamp=none --sign - "$RES_DIR/taromesh-updater"
  else
    codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" "$RES_DIR/taromesh-updater"
  fi
fi
# NE 辅助 dylib（GUI 通过 dlopen 加载，必须先于宿主 App 签名）。
if [ -f "$STAGE/Contents/Frameworks/libTaroMeshNEHelper.dylib" ]; then
  if [ "$SIGN_IDENTITY" = "-" ]; then
    codesign --force --timestamp=none --sign - "$STAGE/Contents/Frameworks/libTaroMeshNEHelper.dylib"
  else
    codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" \
      "$STAGE/Contents/Frameworks/libTaroMeshNEHelper.dylib"
  fi
fi
# 托盘 App 先于宿主 App 签名（由内到外）。托盘是独立 bundle id 的辅助 App，
# 不带受限 entitlements（NE / App Group），否则内核会以 "restricted
# entitlements" 拒绝启动。
if [ -d "$TRAY_APP" ]; then
  if [ "$SIGN_IDENTITY" = "-" ]; then
    codesign --force --timestamp=none --sign - "$TRAY_APP"
  else
    codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" "$TRAY_APP"
  fi
fi
codesign --verify --strict --verbose=1 "$NE_DEST/$(basename "$NE")"
if [ "$SIGN_IDENTITY" = "-" ]; then
  codesign --force --timestamp=none --entitlements "$ENTITLEMENTS" --sign - "$STAGE"
else
  codesign --force --options runtime --timestamp \
    --entitlements "$ENTITLEMENTS" --sign "$SIGN_IDENTITY" "$STAGE"
fi

say "校验"
codesign --verify --deep --strict --verbose=2 "$STAGE"
if [ "$SIGN_IDENTITY" != "-" ]; then
  codesign -d --entitlements :- "$STAGE" >/tmp/taromesh-app-entitlements.plist 2>/dev/null || true
  grep -q "system-extension.install" /tmp/taromesh-app-entitlements.plist \
    || die "宿主 App 缺少 com.apple.developer.system-extension.install entitlement（需更新 Developer ID profile）"
  grep -q "packet-tunnel-provider-systemextension" /tmp/taromesh-app-entitlements.plist \
    || die "宿主 App 缺少 packet-tunnel-provider-systemextension entitlement"
  grep -q "group.com.taromesh" /tmp/taromesh-app-entitlements.plist \
    || die "宿主 App 缺少 App Group entitlement"
  codesign -dv --verbose=4 "$STAGE" 2>&1 | grep -E "Identifier|TeamIdentifier|Authority=|Timestamp"
fi

say "生成公证压缩包"
ZIP="$DIST/TaroMesh-$(date +%Y%m%d-%H%M%S).zip"
ditto -c -k --keepParent "$STAGE" "$ZIP"

NOTARIZED=0
if [ -n "$NOTARY_PROFILE" ] && [ "$SIGN_IDENTITY" != "-" ]; then
  say "提交 App 公证（notarytool）"
  xcrun notarytool submit "$ZIP" --keychain-profile "$NOTARY_PROFILE" --wait
  say "装订 App 公证票据"
  xcrun stapler staple "$STAGE"
  xcrun stapler validate "$STAGE"
  # 提交时 ZIP 内的 App 还没有票据：装订后重新打包，交付的 ZIP 才能离线验证。
  ditto -c -k --keepParent "$STAGE" "$ZIP"
  NOTARIZED=1
else
  say "跳过 App 公证"
  printf '  手动公证：\n    xcrun notarytool store-credentials taromesh-notary --apple-id <AppleID> --team-id %s --password <app-specific-password>\n    TAROMESH_NOTARY_PROFILE=taromesh-notary bash scripts/package.macos.sh\n' "$TEAM_ID"
fi

# dmg 绿色安装包（默认生成；TAROMESH_DMG=0 跳过）。必须在 App 装订票据之后
# 生成，才能把已公证、可离线验证的 .app 收进去；有公证凭据时 DMG 本身也提交
# 公证并装订票据。
if [ "${TAROMESH_DMG:-1}" = "1" ]; then
  say "生成 dmg 安装镜像"
  DMG="$DIST/TaroMesh-$(date +%Y%m%d-%H%M%S).dmg"
  DMG_STAGING="$(mktemp -d)"
  mkdir -p "$DMG_STAGING/TaroMesh"
  ditto "$STAGE" "$DMG_STAGING/TaroMesh/TaroMesh.app"
  ln -s /Applications "$DMG_STAGING/TaroMesh/Applications"
  hdiutil create -volname "TaroMesh" -srcfolder "$DMG_STAGING/TaroMesh" \
    -ov -format UDZO "$DMG"
  rm -rf "$DMG_STAGING"
  say "  dmg: $DMG"
  if [ "$NOTARIZED" = "1" ]; then
    say "提交 DMG 公证（notarytool）"
    xcrun notarytool submit "$DMG" --keychain-profile "$NOTARY_PROFILE" --wait
    say "装订 DMG 公证票据"
    xcrun stapler staple "$DMG"
    xcrun stapler validate "$DMG"
  fi
fi

if [ "$NOTARIZED" = "1" ]; then
  say "校验公证结果"
  spctl -a -vv --type execute "$STAGE"
fi

say "完成"
printf '  App:  %s\n  Zip:  %s\n  NE:   %s\n' "$STAGE" "$ZIP" "$NE_DEST/$(basename "$NE")"
if [ "${TAROMESH_DMG:-1}" = "1" ] && [ -n "${DMG:-}" ]; then
  printf '  dmg:  %s\n' "$DMG"
fi
