#!/bin/sh
# TaroMesh Web Server 卸载程序 / Uninstaller
set -eu
APP_NAME="TaroMesh Web Server"
SERVICE_NAME="taromesh-web-server"
PREFIX="/opt/taromesh-web-server"
CONFIG_DIR="/etc/taromesh-web-server"
DATA_DIR="/var/lib/taromesh-web-server"
PURGE=0
QUIET=0
LANG_CODE="en"

detect_lang() { value=${TAROMESH_LANG:-${LC_ALL:-${LANG:-}}}; case "$value" in zh|zh_*|zh-*|*_CN*|*_cn*) LANG_CODE=zh ;; *) LANG_CODE=en ;; esac; }
say() { if [ "$LANG_CODE" = zh ]; then printf '%s' "$1"; else printf '%s' "$2"; fi; }
log() { [ "$QUIET" = 1 ] || printf '\033[1;36m== %s\033[0m\n' "$(say "$1" "$2")"; }
info() { [ "$QUIET" = 1 ] || printf '   %s\n' "$(say "$1" "$2")"; }
warn() { printf '\033[1;33m%s: %s\033[0m\n' "$(say '警告' 'Warning')" "$(say "$1" "$2")" >&2; }
for arg in "$@"; do case "$arg" in -h|--help) detect_lang; echo "$APP_NAME: sudo sh $0 [--purge] [--lang=zh|en]"; exit 0 ;; esac; done
if [ "$(id -u)" -ne 0 ]; then if command -v sudo >/dev/null 2>&1; then exec sudo -- sh "$0" "$@"; fi; echo "run as root" >&2; exit 1; fi
while [ $# -gt 0 ]; do
    case "$1" in
        --purge) PURGE=1 ;;
        --keep-config|--from-installer) ;;
        --quiet) QUIET=1 ;;
        --lang=*) TAROMESH_LANG=${1#*=} ;;
        --lang) shift; [ $# -gt 0 ] || exit 2; TAROMESH_LANG=$1 ;;
        -h|--help) exit 0 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done
detect_lang

resolve_self() { target=$0; if command -v readlink >/dev/null 2>&1; then resolved=$(readlink -f "$target" 2>/dev/null || true); [ -n "${resolved:-}" ] && target=$resolved; fi; CDPATH= cd -- "$(dirname -- "$target")" && pwd; }
SCRIPT_DIR=$(resolve_self)
if [ -x "$SCRIPT_DIR/bin/web-server" ]; then PREFIX=$SCRIPT_DIR; fi
ini_get() { [ -f "$1" ] || return 0; sed -n "s/^$2=//p" "$1" | head -n 1; }
for candidate in "$PREFIX/install.ini" "$DATA_DIR/install.ini" "$CONFIG_DIR/install.ini"; do
    [ -f "$candidate" ] || continue
    v=$(ini_get "$candidate" install_dir); [ -n "$v" ] && PREFIX=$v
    v=$(ini_get "$candidate" config); [ -n "$v" ] && CONFIG_DIR=$(dirname "$v")
    v=$(ini_get "$candidate" data_dir); [ -n "$v" ] && DATA_DIR=$v
    break
done
case "$PREFIX" in /?*) ;; *) echo "invalid install dir: $PREFIX" >&2; exit 1 ;; esac
case "$PREFIX" in /|/opt|/usr|/usr/local) echo "refusing system dir: $PREFIX" >&2; exit 1 ;; esac

log "卸载 $APP_NAME（$PREFIX）" "Uninstalling $APP_NAME ($PREFIX)"
if command -v systemctl >/dev/null 2>&1; then
    systemctl stop "$SERVICE_NAME" 2>/dev/null || true
    systemctl disable "$SERVICE_NAME" 2>/dev/null || true
    rm -f "/etc/systemd/system/$SERVICE_NAME.service"
    systemctl daemon-reload 2>/dev/null || true
fi
pkill -f "$PREFIX/bin/web-server" 2>/dev/null || true
sleep 1
rm -f /usr/local/sbin/taromesh-web-server-uninstall
[ -d "$PREFIX" ] && { log "删除程序文件" "Removing program files"; rm -rf "$PREFIX"; }
if [ "$PURGE" = 1 ]; then
    log "按 --purge 删除配置与数据" "Removing config and data (--purge)"
    rm -rf "$CONFIG_DIR" "$DATA_DIR"
    info "已删除 $CONFIG_DIR 与 $DATA_DIR" "Removed $CONFIG_DIR and $DATA_DIR"
else
    rm -f "$DATA_DIR/install.ini" 2>/dev/null || true
    info "已保留配置与数据：$CONFIG_DIR、$DATA_DIR" "Config and data preserved: $CONFIG_DIR, $DATA_DIR"
fi
log "卸载完成" "Uninstall complete"
