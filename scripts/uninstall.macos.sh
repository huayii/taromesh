#!/usr/bin/env bash
# macOS 本地开发环境清理（TaroMesh.app + 网络扩展 + App Group 数据）。
#
# 本地开发用 App Extension（Contents/PlugIns/TaroMeshNE.appex）：把 App
# 拖到废纸篓就会连同 appex 一起删除。但 NETunnelProviderManager 创建的
# VPN 配置不会随 App 删除自动消失，所以本脚本在删除前调用
# `client-gui --ne-deactivate` 停止隧道并删掉 VPN 配置，再清 App Group /
# Application Support 数据。旧 System Extension 注册（如果有）也一并清理。
#
# 用法（在 Mac 的终端/GUI 会话里）：
#   bash scripts/uninstall.macos.sh                # 清理 /Applications/TaroMesh.app
#   bash scripts/uninstall.macos.sh ~/taromesh-dist/TaroMesh.app
set -euo pipefail

APP="${1:-/Applications/TaroMesh.app}"
TEAM_ID="${TAROMESH_TEAM_ID:-}"
NE_BUNDLE_ID="${TAROMESH_NE_BUNDLE_ID:-com.taromesh.client.ne}"

say() { printf '\n== %s\n' "$*"; }
SUDO=""
if [ "$(id -u)" -ne 0 ]; then
  SUDO="sudo"
fi

say "退出 TaroMesh / 菜单栏托盘 / 网络扩展"
osascript -e 'tell application "TaroMesh" to quit' >/dev/null 2>&1 || true
pkill -f "$APP/Contents/MacOS/client-gui" >/dev/null 2>&1 || true
pkill -f "TaroMeshTray.app/Contents/MacOS/taromesh-tray" >/dev/null 2>&1 || true
pkill -f "TaroMeshNE.appex/Contents/MacOS/TaroMeshNE" >/dev/null 2>&1 || true

say "停止隧道、删除 VPN 配置与用户数据"
if [ -x "$APP/Contents/MacOS/client-gui" ]; then
  # VPN 配置是 per-user 的：脚本用 sudo 跑时要切回登录用户执行 CLI。
  # `--uninstall` = 停隧道 + 删 VPN 配置 + 删 App Group/Application Support/
  # 缓存/偏好设置，回到“从未安装”的状态（重装会重新弹系统授权）。
  CONSOLE_USER="$(stat -f '%Su' /dev/console 2>/dev/null || true)"
  if [ "$(id -u)" -eq 0 ] && [ -n "$CONSOLE_USER" ] && [ "$CONSOLE_USER" != "root" ]; then
    sudo -u "$CONSOLE_USER" "$APP/Contents/MacOS/client-gui" --uninstall >/dev/null 2>&1 \
      && echo "已删除 TaroMesh VPN 配置与用户数据" \
      || echo "删除 VPN 配置失败（可重试或在系统设置里手动删除 TaroMesh）"
  else
    "$APP/Contents/MacOS/client-gui" --uninstall >/dev/null 2>&1 \
      && echo "已删除 TaroMesh VPN 配置与用户数据" \
      || echo "删除 VPN 配置失败（可重试或在系统设置里手动删除 TaroMesh）"
  fi
else
  echo "找不到 $APP，跳过 VPN 配置清理"
fi

say "移除旧 launchd 服务/托盘（如果有）"
for label in $(launchctl list 2>/dev/null | awk '/com\.taromesh\.(tray|taromesh-daemon)/{print $3}'); do
  launchctl bootout "gui/$(id -u)/$label" >/dev/null 2>&1 || true
done
for label in $($SUDO launchctl list 2>/dev/null | awk '/com\.taromesh\.(tray|taromesh-daemon)/{print $3}'); do
  $SUDO launchctl bootout "system/$label" >/dev/null 2>&1 || true
done
$SUDO pkill -f 'Application Support/TaroMesh/service/taromesh-tray' >/dev/null 2>&1 || true
$SUDO pkill -f 'Application Support/TaroMesh/service/clientd' >/dev/null 2>&1 || true
$SUDO rm -f /Library/LaunchDaemons/com.taromesh.*.plist /Library/LaunchAgents/com.taromesh.*.plist \
  "$HOME/Library/LaunchAgents"/com.taromesh.*.plist >/dev/null 2>&1 || true

say "移除旧 System Extension 注册（如果有）"
if [ -n "$TEAM_ID" ]; then
  $SUDO systemextensionsctl uninstall "$TEAM_ID" "$NE_BUNDLE_ID" >/dev/null 2>&1 \
    && echo "已移除 $NE_BUNDLE_ID" \
    || echo "没有已安装的 System Extension（App Extension 不需要此步）"
else
  echo "未设置 TAROMESH_TEAM_ID，跳过 System Extension 清理（App Extension 不需要此步）"
fi

say "注销 App / appex 注册"
LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
[ -x "$LSREGISTER" ] && "$LSREGISTER" -u "$APP" >/dev/null 2>&1 || true
pluginkit -r "$APP/Contents/PlugIns/TaroMeshNE.appex" >/dev/null 2>&1 || true

say "删除 App 与本地数据"
rm -rf "$APP" \
       "$HOME/Applications/TaroMesh.app" \
       "$HOME/taromesh-dist/TaroMesh.app" \
       "$HOME/Library/Application Support/TaroMesh" \
       "$HOME/Library/Group Containers/group.com.taromesh" \
       "$HOME/Library/Containers/com.taromesh.client" \
       "$HOME/Library/Application Scripts/com.taromesh.client" \
       "$HOME/Library/Application Scripts/group.com.taromesh" \
       "$HOME/Library/Caches/com.taromesh.client" \
       "$HOME/Library/WebKit/com.taromesh.client" \
       "$HOME/Library/Saved Application State/com.taromesh.client.savedState"
rm -f "$HOME"/.taromesh*.sock "$HOME"/.taromesh-tray*.sock

say "检查残留"
systemextensionsctl list 2>/dev/null | tail -3 || true
scutil --nc list 2>/dev/null | grep -i taromesh || echo "无 TaroMesh VPN 配置"
echo "完成。"
