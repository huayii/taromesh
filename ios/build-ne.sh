#!/usr/bin/env bash
# 手工组装 macOS System Extension（TaroMeshNE.systemextension）。
# 需要：Xcode CLT、已构建的 target/debug/libclient.a、已签名的开发者证书。
# 注意：正式注册还需 Network Extension provisioning profile（com.taromesh.client.ne），
# 见 docs/macos-ios-migration.md 的说明。
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$PWD"
OUT="$ROOT/ios/build"
BUNDLE="$OUT/TaroMeshNE.systemextension"
rm -rf "$BUNDLE"
mkdir -p "$BUNDLE/Contents/MacOS"
SDL=$(xcrun --sdk macosx --show-sdk-path)
xcrun -sdk macosx swiftc \
  -target x86_64-apple-macos12.0 \
  -module-name TaroMeshNE \
  -O \
  -framework NetworkExtension \
  -framework Security -framework CoreFoundation -framework SystemConfiguration \
  -framework CoreGraphics -framework CoreVideo -framework CoreMedia -framework QuartzCore \
  -framework AppKit -framework ApplicationServices -framework IOKit -framework AudioToolbox \
  -framework CoreAudio -framework VideoToolbox -framework Metal -framework CoreImage \
  -framework CoreServices -framework UniformTypeIdentifiers -framework Carbon -framework CoreText \
  -framework IOSurface -framework OpenGL \
  -framework CFNetwork -framework Foundation \
  -import-objc-header ios/TaroMeshNE/TaroMesh-Bridging-Header.h \
  -L "$ROOT/target/debug" -lclient \
  -lresolv -liconv -lz -lc++ \
  -o "$BUNDLE/Contents/MacOS/TaroMeshNE" \
  ios/TaroMeshNE/PacketTunnelProvider.swift
cat > "$BUNDLE/Contents/Info.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleDisplayName</key><string>TaroMeshNE</string>
  <key>CFBundleExecutable</key><string>TaroMeshNE</string>
  <key>CFBundleIdentifier</key><string>com.taromesh.client.ne</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>TaroMeshNE</string>
  <key>CFBundlePackageType</key><string>XPC!</string>
  <key>CFBundleShortVersionString</key><string>0.1.9</string>
  <key>CFBundleVersion</key><string>10</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSExtension</key><dict>
    <key>NSExtensionPointIdentifier</key><string>com.apple.networkextension.packet-tunnel</string>
    <key>NSExtensionPrincipalClass</key><string>TaroMeshNE.PacketTunnelProvider</string>
  </dict>
</dict></plist>
EOF
cat > "$BUNDLE/Contents/entitlements.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>com.apple.developer.networking.networkextension</key>
  <array><string>packet-tunnel-provider</string></array>
  <key>com.apple.security.app-sandbox</key><true/>
  <key>com.apple.security.network.client</key><true/>
  <key>com.apple.security.network.server</key><true/>
  <key>com.apple.security.application-groups</key>
  <array><string>group.com.taromesh</string></array>
</dict></plist>
EOF
echo "built: $BUNDLE"
ls -lh "$BUNDLE/Contents/MacOS/TaroMeshNE"