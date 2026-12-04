#!/usr/bin/env bash
# TaroMesh iOS 一键打包（开发机 Windows/Linux 通过 SSH 驱动 Mac）。
#
# 产出两个同 Bundle ID（com.taromesh.client）、同分发证书的 .ipa：
#   testflight : 信令 signal.example.com（可连，用于 TestFlight 内测）
#   filing     : 信令 ws.taromesh.com（备案专用，供工信部/腾讯云备案填报一致）
# 两者仅包内 config.ini 的 signal= 不同，由 TAROMESH_SIGNAL_URL 在打包时注入。
#
# 用法：
#   bash scripts/package-ios-ipa.sh                # both（testflight + filing）
#   bash scripts/package-ios-ipa.sh --testflight
#   bash scripts/package-ios-ipa.sh --filing --skip-lib
#
# 关键流程：archive 由 Xcode 自动签名完成（工程 CODE_SIGN_IDENTITY=iPhone Developer）；
# 分发证书在 -exportArchive（method=app-store-connect, automatic）阶段生成/重签。
# 不能在 xcodebuild archive 直接指定 Apple Distribution（会报 conflicting provisioning）。
#
# 环境变量：
#   TAROMESH_MACOS_HOST        默认 apple@198.18.18.49
#   TAROMESH_MACOS_SSH_OPTS    额外 ssh 参数（无密钥时用 SSH_ASKPASS 走密码）
#   TAROMESH_KEYCHAIN_PASSWORD SSH 会话解锁 Mac login keychain
#   TAROMESH_TEAM_ID           Apple Developer Team ID（必填，运行时传入）
set -euo pipefail

HOST=$(printenv TAROMESH_MACOS_HOST || true)
[ -n "$HOST" ] || HOST="apple@198.18.18.49"
SSH_OPTS=$(printenv TAROMESH_MACOS_SSH_OPTS || true)
[ -n "$SSH_OPTS" ] || SSH_OPTS="-o ConnectTimeout=15"
REMOTE_DIR=$(printenv TAROMESH_MACOS_DIR || true)
[ -n "$REMOTE_DIR" ] || REMOTE_DIR="taromesh-macos"
TEAM_ID=$(printenv TAROMESH_TEAM_ID || true)
[ -n "$TEAM_ID" ] || TEAM_ID="${TAROMESH_DEFAULT_TEAM_ID:-YOUR_TEAM_ID}"
SIGNAL_TF=$(printenv TAROMESH_SIGNAL_URL_TESTFLIGHT || true)
[ -n "$SIGNAL_TF" ] || SIGNAL_TF="wss://signal.example.com:8081/ws"
SIGNAL_FILING=$(printenv TAROMESH_SIGNAL_URL_FILING || true)
[ -n "$SIGNAL_FILING" ] || SIGNAL_FILING="wss://signal.example.com/ws"
KEYCHAIN_PW=$(printenv TAROMESH_KEYCHAIN_PASSWORD || true)
[ -n "$KEYCHAIN_PW" ] || KEYCHAIN_PW=""

REPO="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$REPO/artifacts/ios/release"
mkdir -p "$OUT"

DO_TF=0; DO_FILING=0; SKIP_LIB=0; SKIP_REPORT=0
for arg in "$@"; do
  case "$arg" in
    --both) DO_TF=1; DO_FILING=1 ;;
    --testflight) DO_TF=1 ;;
    --filing) DO_FILING=1 ;;
    --skip-lib) SKIP_LIB=1 ;;
    --no-report) SKIP_REPORT=1 ;;
    -h|--help) sed -n '2,26p' "$0"; exit 0 ;;
    *) echo "未知参数：$arg" >&2; exit 2 ;;
  esac
done
if [ "$DO_TF" -eq 0 ] && [ "$DO_FILING" -eq 0 ]; then DO_TF=1; DO_FILING=1; fi

rssh() { ssh $SSH_OPTS "$HOST" "$@"; }
section() { printf '\n== %s\n' "$*"; }

STEP="准备"
trap 'rc=$?; echo "失败：$STEP（exit $rc）" >&2; exit $rc' ERR

section "[1/4] 环境检查（$HOST）"
rssh 'true' >/dev/null
rssh "export PATH=\"/usr/local/bin:\$HOME/.cargo/bin:/opt/homebrew/bin:\$PATH\"
  set -e
  echo \"host: \$(hostname) \$(sw_vers -productVersion) \$(uname -m)\"
  command -v xcodebuild >/dev/null
  xcodebuild -version | head -1
  if [ -n '$KEYCHAIN_PW' ]; then
    security unlock-keychain -p '$KEYCHAIN_PW' \"\$HOME/Library/Keychains/login.keychain-db\" >/dev/null 2>&1 || true
    # 允许 codesign 无 GUI 交互访问钥匙串私钥（否则报 errSecInternalComponent）
    security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k '$KEYCHAIN_PW' \"\$HOME/Library/Keychains/login.keychain-db\" >/dev/null 2>&1 || true
  fi
"

if [ "$SKIP_LIB" -eq 0 ]; then
  section "[2/4] 确保设备版 Rust 静态库（aarch64-apple-ios）"
  STEP="编译设备版 libclient.a"
  if rssh "test -f \"\$HOME/$REMOTE_DIR/target/aarch64-apple-ios/release/libclient.a\" && echo HAVE || echo MISSING" | grep -q HAVE; then
    echo "  已有，跳过"
  else
    echo "  编译中（10-20 分钟）..."
    rssh "export PATH=\"/usr/local/bin:\$HOME/.cargo/bin:/opt/homebrew/bin:\$PATH\"
      cd \"\$HOME/$REMOTE_DIR\"
      PLATFORM_NAME=iphoneos CURRENT_ARCH=arm64 CONFIGURATION=Release bash scripts/build-ios-lib.sh"
  fi
else
  section "[2/4] 跳过设备版库编译（--skip-lib）"
fi

section "[3/4] 生成导出配置"
cat > "$OUT/.exportOptions-appstore.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>method</key><string>app-store-connect</string>
    <key>signingStyle</key><string>automatic</string>
    <key>teamID</key><string>$TEAM_ID</string>
    <key>uploadSymbols</key><true/>
    <key>destination</key><string>export</string>
</dict>
</plist>
PLIST
scp $SSH_OPTS "$OUT/.exportOptions-appstore.plist" "$HOST:$REMOTE_DIR/exportOptions-appstore.plist" >/dev/null
rm -f "$OUT/.exportOptions-appstore.plist"

build_variant() {
  variant="$1"; signal="$2"; outfile="$3"
  arch="\$HOME/taromesh-$variant.xcarchive"
  exp="\$HOME/taromesh-export-$variant"
  section "打包 $variant（signal=$signal）"
  STEP="打包 $variant"
  # 解锁 + 授权 codesign 访问私钥，必须在与 xcodebuild 同一个 SSH 会话里执行，
  # 否则 headless 会话 CodeSign 会报 errSecInternalComponent。
  local kc_pre=":"
  if [ -n "$KEYCHAIN_PW" ]; then
    kc_pre="security unlock-keychain -p '$KEYCHAIN_PW' \"\$HOME/Library/Keychains/login.keychain-db\" && security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k '$KEYCHAIN_PW' \"\$HOME/Library/Keychains/login.keychain-db\""
  fi
  rssh "export PATH=\"/usr/local/bin:\$HOME/.cargo/bin:/opt/homebrew/bin:\$PATH\"
    $kc_pre
    cd \"\$HOME/$REMOTE_DIR\"
    export TAROMESH_SIGNAL_URL='$signal'
    rm -rf \"$arch\" \"$exp\"
    xcodebuild archive -project ios/xcode-ios/TaroMeshIOS.xcodeproj -scheme TaroMeshIOS \
      -configuration Release -destination 'generic/platform=iOS' \
      -archivePath \"$arch\" -allowProvisioningUpdates \
      CODE_SIGN_STYLE=Automatic DEVELOPMENT_TEAM=$TEAM_ID
    xcodebuild -exportArchive -archivePath \"$arch\" \
      -exportOptionsPlist \"\$HOME/$REMOTE_DIR/exportOptions-appstore.plist\" \
      -exportPath \"$exp\" -allowProvisioningUpdates
  "
  STEP="回传 $variant"
  scp $SSH_OPTS "$HOST:taromesh-export-$variant/TaroMeshIOS.ipa" "$OUT/$outfile" >/dev/null
  echo "  产物：$OUT/$outfile"
  rssh "rm -rf \"$arch\" \"$exp\"" || true
}

section "[4/4] 逐版本 archive + export"
if [ "$DO_TF" -eq 1 ]; then
  build_variant testflight "$SIGNAL_TF" "TaroMeshIOS-testflight-signal.example.com.ipa"
fi
if [ "$DO_FILING" -eq 1 ]; then
  build_variant filing "$SIGNAL_FILING" "TaroMeshIOS-filing-ws.taromesh.com.ipa"
  if [ "$SKIP_REPORT" -eq 0 ]; then
    PS_EXE=""
    for c in pwsh pwsh.exe powershell powershell.exe; do
      if command -v "$c" >/dev/null 2>&1; then PS_EXE="$c"; break; fi
    done
    if [ -z "$PS_EXE" ] && [ -x "/c/Program Files/PowerShell/7/pwsh.exe" ]; then PS_EXE="/c/Program Files/PowerShell/7/pwsh.exe"; fi
    if [ -n "$PS_EXE" ]; then
      echo ""
      echo "生成备案信息报告..."
      "$PS_EXE" -NoProfile -File "$REPO/scripts/app-filing-info-ios.ps1" \
        -Ipa "$OUT/TaroMeshIOS-filing-ws.taromesh.com.ipa" \
        -OutputFile "$REPO/artifacts/filing/app-filing-info-ios.md"
    else
      echo "  未找到 PowerShell，跳过报告生成（可手动运行 scripts/app-filing-info-ios.ps1）" >&2
    fi
  fi
fi

echo ""
echo "完成。IPA 目录：$OUT"
