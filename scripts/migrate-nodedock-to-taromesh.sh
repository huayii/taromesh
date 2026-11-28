#!/usr/bin/env bash
# migrate-nodedock-to-taromesh.sh
#
# 一次性迁移脚本：清理上一代 "nodedock" 命名的服务 / 虚拟网卡 / 防火墙 zone /
# 登录自启项，让 TaroMesh（taromesh）接管。幂等，可重复执行。
#
# 数据默认只「备份」不删除；加 --purge 才会删除旧数据目录。
# 外部域名（*.nodedock.dev / *.nodedock.net）本脚本不涉及：taromesh.dev/net
# 尚未注册，线上端点保持原域名。
#
# 用法:
#   sudo scripts/migrate-nodedock-to-taromesh.sh            # 只清理服务/网卡/自启，备份旧数据
#   sudo scripts/migrate-nodedock-to-taromesh.sh --purge    # 额外删除旧数据目录
set -uo pipefail

PURGE=0
for a in "$@"; do [ "$a" = "--purge" ] && PURGE=1; done

TS="$(date +%Y%m%d-%H%M%S)"
BK="${HOME}/taromesh-migration-backup-${TS}"
mkdir -p "$BK" 2>/dev/null || true
log() { printf '[migrate] %s\n' "$*"; }

# ---- 1. systemd (Linux) ----
if command -v systemctl >/dev/null 2>&1; then
  while IFS= read -r u; do
    [ -n "$u" ] || continue
    log "systemd: 停止并删除 $u"
    systemctl disable --now "$u" 2>/dev/null || true
    rm -f "/etc/systemd/system/$u"
  done < <(systemctl list-unit-files 'nodedock-daemon*' --no-legend 2>/dev/null | awk '{print $1}')
  systemctl daemon-reload 2>/dev/null || true
fi

# ---- 2. launchd (macOS) ----
if command -v launchctl >/dev/null 2>&1; then
  for p in /Library/LaunchDaemons/com.nodedock.*.plist; do
    [ -e "$p" ] || continue
    log "launchd: 卸载 $p"
    launchctl bootout system "$p" 2>/dev/null || launchctl unload "$p" 2>/dev/null || true
    rm -f "$p"
  done
fi

# ---- 3. 登录自启（桌面托盘） ----
rm -f /etc/xdg/autostart/nodedock-tray*.desktop 2>/dev/null || true

# ---- 4. WireGuard 旧虚拟网卡 ----
if command -v ip >/dev/null 2>&1 && ip link show nodedockwg >/dev/null 2>&1; then
  log "删除旧虚拟网卡 nodedockwg"
  ip link delete nodedockwg 2>/dev/null || true
fi

# ---- 5. 防火墙（OpenWrt UCI zone） ----
if command -v uci >/dev/null 2>&1 && uci -q get firewall.nodedock >/dev/null 2>&1; then
  log "删除 UCI 防火墙 zone firewall.nodedock"
  uci delete firewall.nodedock 2>/dev/null || true
  uci commit firewall 2>/dev/null || true
  /etc/init.d/firewall reload 2>/dev/null || true
fi

# ---- 6. 旧数据：先备份 ----
shopt -s nullglob
for d in "$HOME"/.nodedock* "$HOME"/.local/share/nodedock /opt/nodedock /opt/nodedock-* /etc/nodedock; do
  [ -e "$d" ] || continue
  log "备份 $d -> $BK/"
  cp -a "$d" "$BK"/ 2>/dev/null || true
done

if [ "$PURGE" = "1" ]; then
  log "--purge：删除旧数据目录"
  rm -rf "$HOME"/.nodedock* "$HOME"/.local/share/nodedock /opt/nodedock /opt/nodedock-* /etc/nodedock 2>/dev/null || true
fi

log "完成。旧数据已备份到: $BK"
log "启动 TaroMesh 并验证无误后，可手动删除该备份，或用 --purge 重跑。"
