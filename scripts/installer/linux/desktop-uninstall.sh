#!/bin/sh
# TaroMesh Linux 桌面版卸载程序 / TaroMesh Linux desktop uninstaller
#
# 默认停止/删除服务、删除程序与桌面入口，保留配置与数据；
# --purge 一并删除 /etc/taromesh 与 /var/lib/taromesh。

set -eu

APP_NAME="TaroMesh"
PREFIX="/opt/taromesh"
CONFIG_DIR="/etc/taromesh"
DATA_DIR="/var/lib/taromesh"
PURGE=0
QUIET=0
LANG_CODE="en"

detect_lang() {
    value=${TAROMESH_LANG:-${LC_ALL:-${LANG:-}}}
    case "$value" in
        zh|zh_*|zh-*|*_CN*|*_cn*) LANG_CODE="zh" ;;
        *) LANG_CODE="en" ;;
    esac
}
say() { if [ "$LANG_CODE" = "zh" ]; then printf '%s' "$1"; else printf '%s' "$2"; fi; }
log()  { [ "$QUIET" = 1 ] || printf '\033[1;36m== %s\033[0m\n' "$(say "$1" "$2")"; }
info() { [ "$QUIET" = 1 ] || printf '   %s\n' "$(say "$1" "$2")"; }
warn() { printf '\033[1;33m%s: %s\033[0m\n' "$(say '警告' 'Warning')" "$(say "$1" "$2")" >&2; }

for arg in "$@"; do
    case "$arg" in
        -h|--help) detect_lang; echo "用法 / Usage: sudo sh $0 [--purge] [--lang=zh|en]"; exit 0 ;;
        --lang=*) TAROMESH_LANG=${arg#*=} ;;
    esac
done

if [ "$(id -u)" -ne 0 ]; then
    if command -v sudo >/dev/null 2>&1; then
        exec sudo -- sh "$0" "$@"
    fi
    printf '卸载失败 / Uninstall failed: 请以 root 运行 / run as root: sudo sh %s\n' "$0" >&2
    exit 1
fi

while [ $# -gt 0 ]; do
    case "$1" in
        --purge) PURGE=1 ;;
        --keep-config|--from-installer) ;;
        --quiet) QUIET=1 ;;
        --lang=*) TAROMESH_LANG=${1#*=} ;;
        --lang) shift; [ $# -gt 0 ] || exit 2; TAROMESH_LANG=$1 ;;
        -h|--help) detect_lang; echo "用法 / Usage: sudo sh $0 [--purge] [--lang=zh|en]"; exit 0 ;;
        *) echo "未知参数 / unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done
detect_lang

resolve_self() {
    target=$0
    if command -v readlink >/dev/null 2>&1; then
        resolved=$(readlink -f "$target" 2>/dev/null || true)
        [ -n "$resolved" ] && target=$resolved
    fi
    CDPATH= cd -- "$(dirname -- "$target")" && pwd
}
SCRIPT_DIR=$(resolve_self)
if [ -x "$SCRIPT_DIR/client-gui" ] || [ -x "$SCRIPT_DIR/service/client" ]; then
    PREFIX=$SCRIPT_DIR
fi

ini_get() { [ -f "$1" ] || return 0; sed -n "s/^$2=//p" "$1" | head -n 1; }

solve_manifest=""
for candidate in "$PREFIX/install.ini" "$DATA_DIR/install.ini" "$CONFIG_DIR/install.ini"; do
    [ -f "$candidate" ] && { solve_manifest=$candidate; break; }
done

SERVICE_USER=""
if [ -n "$solve_manifest" ]; then
    manifest_prefix=$(ini_get "$solve_manifest" install_dir)
    manifest_config=$(ini_get "$solve_manifest" config)
    manifest_data=$(ini_get "$solve_manifest" data_dir)
    manifest_user=$(ini_get "$solve_manifest" service_user)
    [ -n "$manifest_prefix" ] && PREFIX=$manifest_prefix
    if [ -n "$manifest_config" ]; then CONFIG_DIR=$(dirname "$manifest_config"); fi
    [ -n "$manifest_data" ] && DATA_DIR=$manifest_data
    [ -n "$manifest_user" ] && SERVICE_USER=$manifest_user
fi

case "$PREFIX" in
    /?*) ;;
    *) echo "拒绝删除非法安装目录 / invalid install dir: $PREFIX" >&2; exit 1 ;;
esac
case "$PREFIX" in
    /|/opt|/usr|/usr/local) echo "拒绝删除系统目录 / refusing system dir: $PREFIX" >&2; exit 1 ;;
esac

log "卸载 $APP_NAME 桌面版（程序目录 $PREFIX）" "Uninstalling $APP_NAME desktop (program dir $PREFIX)"

# 停服务 / 删 unit / 删托盘自启动
if [ -x "$PREFIX/service/service-installer" ]; then
    "$PREFIX/service/service-installer" uninstall "$PREFIX/service" --config "$CONFIG_DIR/config.ini" >/dev/null 2>&1 || \
        warn "服务卸载返回非零，继续清理" "service uninstall returned non-zero; continuing"
fi
pkill -f "$PREFIX/client-gui" 2>/dev/null || true
pkill -f "$PREFIX/service/taromesh-tray" 2>/dev/null || true
pkill -f "$PREFIX/bin/client" 2>/dev/null || true
rm -f /etc/xdg/autostart/taromesh-tray*.desktop 2>/dev/null || true
sleep 1

# 桌面入口与图标
rm -f /usr/share/applications/taromesh.desktop
rm -f /usr/share/icons/hicolor/256x256/apps/taromesh.png
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database /usr/share/applications >/dev/null 2>&1 || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t /usr/share/icons/hicolor >/dev/null 2>&1 || true

rm -f /usr/local/sbin/taromesh-uninstall
if [ -d "$PREFIX" ]; then
    log "删除程序文件" "Removing program files"
    rm -rf "$PREFIX"
fi

if [ "$PURGE" = 1 ]; then
    log "按 --purge 删除配置与数据" "Removing config and data (--purge)"
    rm -rf "$CONFIG_DIR" "$DATA_DIR"
    info "已删除 $CONFIG_DIR 与 $DATA_DIR" "Removed $CONFIG_DIR and $DATA_DIR"
else
    rm -f "$DATA_DIR/install.ini" 2>/dev/null || true
    info "已保留配置与数据：$CONFIG_DIR、$DATA_DIR" "Config and data preserved: $CONFIG_DIR, $DATA_DIR"
fi

log "卸载完成" "Uninstall complete"
