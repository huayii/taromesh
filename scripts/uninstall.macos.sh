#!/usr/bin/env bash
# macOS 开发机清零：把 TaroMesh 恢复到“从未安装”的状态，便于从 DMG 做首次安装测试。
#
# 清理范围：
#   - 运行中的 GUI / 托盘 / 键鼠注入助手 / 隧道
#   - System Extension 注册（需要系统授权，可能弹出密码框）
#   - NETunnelProviderManager 里的 TaroMesh VPN 配置
#   - /Applications/TaroMesh.app 及用户目录下 TaroMesh 的配置/缓存/App Group/数据库
#   - 旧版 launchd 服务、根用户容器、TCC 授权、LaunchServices 注册
#
# 用法（在 Mac 本机终端、登录用户下执行，不要用 sudo 包裹整个脚本）：
#   bash scripts/uninstall.macos.sh
#   bash scripts/uninstall.macos.sh /Applications/TaroMesh.app
#
# 清理完成后建议重启一次再安装 DMG，确保 System Extension 的待卸载项彻底清空。
set -euo pipefail

APP="${1:-/Applications/TaroMesh.app}"
# 不硬编码团队 ID：优先环境变量，其次从已安装 App 的签名里读取。
TEAM_ID="${TAROMESH_TEAM_ID:-$(codesign -dv --verbose=4 "$APP" 2>&1 | sed -n 's/^TeamIdentifier=//p' | head -1)}"
NE_BUNDLE_ID="${TAROMESH_NE_BUNDLE_ID:-com.taromesh.client.ne}"
LSREGISTER="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"

say() { printf '\n== %s\n' "$*"; }

if [ "$(id -u)" -eq 0 ]; then
  echo "请以登录用户运行：bash scripts/uninstall.macos.sh（脚本会在需要时调用 sudo，不需要 sudo bash）。" >&2
  exit 1
fi
if ! sudo -v; then
  echo "需要 sudo 权限来清理 System Extension / launchd / root 数据。" >&2
  exit 1
fi
# sudo 票据保活，避免清理过程较长时反复输入密码。
( while true; do sudo -n true 2>/dev/null; sleep 50; kill -0 "$$" 2>/dev/null || exit; done ) &
SUDO_KEEP_PID=$!
trap 'kill "$SUDO_KEEP_PID" 2>/dev/null || true' EXIT

remove_ne_configs_with_swift() {
  local tmp
  tmp="$(mktemp /tmp/taromesh-remove-ne.XXXXXX.swift)"
  cat >"$tmp" <<'SWIFT'
import Foundation
import NetworkExtension

let bundleId = "com.taromesh.client.ne"
let done = DispatchGroup()
done.enter()
var removed = 0
NETunnelProviderManager.loadAllFromPreferences { managers, _ in
    let targets = (managers ?? []).filter { manager in
        (manager.protocolConfiguration as? NETunnelProviderProtocol)?.providerBundleIdentifier == bundleId
    }
    removed = targets.count
    if targets.isEmpty {
        done.leave()
        return
    }
    let inner = DispatchGroup()
    for manager in targets {
        inner.enter()
        manager.removeFromPreferences { _ in inner.leave() }
    }
    inner.notify(queue: .main) { done.leave() }
}
let deadline = Date().addingTimeInterval(15)
while done.wait(timeout: .now() + 0.05) == .timedOut {
    RunLoop.main.run(until: Date().addingTimeInterval(0.05))
    if Date() > deadline { break }
}
print("removed \(removed) VPN configuration(s)")
SWIFT
  /usr/bin/swift "$tmp" 2>/dev/null || true
  rm -f "$tmp"
}

say "退出 TaroMesh / 菜单栏托盘 / 键鼠助手 / 后台服务"
osascript -e 'tell application "TaroMesh" to quit' >/dev/null 2>&1 || true
pkill -x client-gui >/dev/null 2>&1 || true
pkill -x taromesh-tray >/dev/null 2>&1 || true
pkill -x taromesh-input >/dev/null 2>&1 || true
pkill -f 'TaroMeshTray.app/Contents/MacOS/taromesh-tray' >/dev/null 2>&1 || true
pkill -f 'Application Support/TaroMesh/service/taromesh-tray' >/dev/null 2>&1 || true
pkill -f 'Application Support/TaroMesh/service/clientd' >/dev/null 2>&1 || true
pkill -f 'TaroMeshNE.appex/Contents/MacOS/TaroMeshNE' >/dev/null 2>&1 || true
sleep 1

say "停止隧道并删除 TaroMesh VPN 配置"
if [ -x "$APP/Contents/MacOS/client-gui" ]; then
  # --uninstall = 停隧道 + 删 VPN 配置 + 删用户数据；保留 App 文件供后续清理。
  "$APP/Contents/MacOS/client-gui" --uninstall >/dev/null 2>&1 \
    && echo "已停止隧道并请求删除 VPN 配置" \
    || echo "App 内清理命令返回失败，继续执行兜底清理"
fi
# App 已被删除/损坏时 --uninstall 不可用，直接从 NetworkExtension 移除 TaroMesh 配置。
if scutil --nc list 2>/dev/null | grep -qi 'TaroMesh'; then
  command -v swift >/dev/null 2>&1 && remove_ne_configs_with_swift || true
fi

say "移除旧 launchd 服务/托盘（如果有）"
for label in $(launchctl list 2>/dev/null | awk '/com\.taromesh\.(tray|taromesh-daemon)/{print $3}'); do
  launchctl bootout "gui/$(id -u)/$label" >/dev/null 2>&1 || true
done
for label in $(sudo launchctl list 2>/dev/null | awk '/com\.taromesh\.(tray|taromesh-daemon)/{print $3}'); do
  sudo launchctl bootout "system/$label" >/dev/null 2>&1 || true
done
sudo rm -f /Library/LaunchDaemons/com.taromesh.*.plist \
  /Library/LaunchAgents/com.taromesh.*.plist \
  "$HOME/Library/LaunchAgents"/com.taromesh.*.plist >/dev/null 2>&1 || true

say "移除 System Extension 注册"
if systemextensionsctl list 2>/dev/null | grep -q "$NE_BUNDLE_ID"; then
  echo "需要系统授权：如弹出密码/允许窗口请确认。"
  sudo systemextensionsctl uninstall "$TEAM_ID" "$NE_BUNDLE_ID" >/dev/null 2>&1 \
    && echo "已提交 System Extension 卸载" \
    || echo "System Extension 卸载需要交互授权：请在“系统设置 → 通用 → 登录项与扩展”或终端弹窗中允许，或重启后重试"
else
  echo "没有已注册的 TaroMesh System Extension"
fi

say "重置 TaroMesh 的 TCC 授权（辅助功能/输入监控）"
tccutil reset Accessibility com.taromesh.client >/dev/null 2>&1 || true
tccutil reset ListenEvent com.taromesh.client >/dev/null 2>&1 || true
tccutil reset PostEvent com.taromesh.client >/dev/null 2>&1 || true
tccutil reset Accessibility com.taromesh.client.tray >/dev/null 2>&1 || true

say "注销 App / 扩展注册"
if [ -x "$LSREGISTER" ]; then
  "$LSREGISTER" -u "$APP" >/dev/null 2>&1 || true
fi
pluginkit -r "$APP/Contents/PlugIns/TaroMeshNE.appex" >/dev/null 2>&1 || true

say "删除 App 与用户目录数据"
defaults delete com.taromesh.client >/dev/null 2>&1 || true
defaults delete com.taromesh.client.tray >/dev/null 2>&1 || true
rm -rf "$APP" \
       "$HOME/Applications/TaroMesh.app" \
       "$HOME/Library/Application Support/TaroMesh" \
       "$HOME/Library/Group Containers/group.com.taromesh" \
       "$HOME/Library/Containers/com.taromesh.client" \
       "$HOME/Library/Containers/com.taromesh.client.ne" \
       "$HOME/Library/Containers/com.taromesh.client.tray" \
       "$HOME/Library/Application Scripts/com.taromesh.client" \
       "$HOME/Library/Application Scripts/com.taromesh.client.ne" \
       "$HOME/Library/Application Scripts/group.com.taromesh" \
       "$HOME/Library/Caches/com.taromesh.client" \
       "$HOME/Library/Caches/com.taromesh.client.ne" \
       "$HOME/Library/Caches/com.taromesh.client.tray" \
       "$HOME/Library/WebKit/com.taromesh.client" \
       "$HOME/Library/HTTPStorages/com.taromesh.client" \
       "$HOME/Library/HTTPStorages/com.taromesh.client.ne" \
       "$HOME/Library/Saved Application State/com.taromesh.client.savedState" \
       "$HOME/Library/Saved Application State/com.taromesh.client.tray.savedState" \
       "$HOME/Library/Preferences/com.taromesh.client.plist" \
       "$HOME/Library/Preferences/com.taromesh.client.plist.lockfile" \
       "$HOME/Library/Preferences/com.taromesh.client.tray.plist" \
       "$HOME/Library/Preferences/com.taromesh.client.tray.plist.lockfile" \
       "$HOME/Library/Preferences/group.com.taromesh.plist" \
       "$HOME/Library/Logs/TaroMesh"
rm -f "$HOME"/.taromesh*.sock "$HOME"/.taromesh-tray*.sock

say "清理 root 用户残留（旧版 System Extension 曾创建）"
sudo rm -rf "/private/var/root/Library/Group Containers/group.com.taromesh" \
            "/var/root/Library/Group Containers/group.com.taromesh" \
            "/private/var/root/Library/Caches/com.taromesh.client" \
            "/private/var/root/Library/Caches/com.taromesh.client.ne" \
            "/private/var/root/Library/HTTPStorages/com.taromesh.client" \
            "/private/var/root/Library/Preferences/com.taromesh.client.plist" \
            "/private/var/root/Library/Preferences/com.taromesh.client.tray.plist" \
            "/private/var/root/Library/Saved Application State/com.taromesh.client.savedState" \
            "/private/var/root/Library/Containers/com.taromesh.client.ne" \
            "/private/var/root/.taromesh.sock" \
            "/private/var/root/.taromesh-tray.sock" \
            /private/var/root/.taromesh*.sock >/dev/null 2>&1 || true

say "检查残留"
EXT_LEFT="$(systemextensionsctl list 2>/dev/null | grep -E "$NE_BUNDLE_ID|TaroMeshNE" || true)"
if [ -n "$EXT_LEFT" ]; then
  printf '%s\n' "$EXT_LEFT"
else
  echo "System Extension：无 TaroMesh 条目"
fi
scutil --nc list 2>/dev/null | grep -i TaroMesh || echo "VPN 配置：无 TaroMesh 条目"
pgrep -fl 'client-gui|taromesh-tray|taromesh-input|com\.taromesh\.client\.ne' || echo "进程：无 TaroMesh 进程"
echo
if [ -n "$EXT_LEFT" ]; then
  echo "注意：System Extension 仍需重启完成卸载（或刚才未在系统授权弹窗中允许）。"
  echo "请重启 Mac；重启后如仍列出 TaroMeshNE，请在本机终端重新运行本脚本并在弹窗中允许。"
  echo "确认列表无 TaroMeshNE 后，再打开 taromesh-macos-0.1.4-x86_64.dmg，拖入 /Applications 首次启动测试。"
else
  echo "清理完成。建议重启一次 Mac，再打开 taromesh-macos-0.1.4-x86_64.dmg，拖入 /Applications 并首次启动测试。"
fi
