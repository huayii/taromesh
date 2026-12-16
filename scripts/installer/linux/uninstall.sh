#!/bin/sh
# TaroMesh Linux 卸载程序 / TaroMesh Linux uninstaller
#
# 默认只删除程序文件并停止/删除服务，配置（/etc/taromesh）与数据
# （/var/lib/taromesh）保留；--purge 一并删除。
#
# By default only program files and services are removed; config and data are
# preserved. Use --purge to delete them too.
#
# 用法 / Usage:
#   sudo /opt/taromesh/uninstall.sh
#   sudo /opt/taromesh/uninstall.sh --purge
#   sudo taromesh-uninstall --lang=en

set -eu

APP_NAME="TaroMesh"
PREFIX="/opt/taromesh"
CONFIG_DIR="/etc/taromesh"
DATA_DIR="/var/lib/taromesh"
PURGE=0
QUIET=0
LANG_CODE="en"

# 先提权再解析参数：exec 时保留原始 $@。
# Elevate before parsing so the original arguments are preserved.
if [ "$(id -u)" -ne 0 ]; then
    if command -v sudo >/dev/null 2>&1; then
        exec sudo -- sh "$0" "$@"
    fi
    printf '卸载失败 / Uninstall failed: 请以 root 运行 / run as root: sudo sh %s\n' "$0" >&2
    exit 1
fi

detect_lang() {
    value=${TAROMESH_LANG:-${LC_ALL:-${LANG:-}}}
    case "$value" in
        zh|zh_*|zh-*|*_CN*|*_cn*) LANG_CODE="zh" ;;
        *) LANG_CODE="en" ;;
    esac
}

say() {
    if [ "$LANG_CODE" = "zh" ]; then
        printf '%s' "$1"
    else
        printf '%s' "$2"
    fi
}

log()  { [ "$QUIET" = 1 ] || printf '\033[1;36m== %s\033[0m\n' "$(say "$1" "$2")"; }
info() { [ "$QUIET" = 1 ] || printf '   %s\n' "$(say "$1" "$2")"; }
warn() { printf '\033[1;33m%s: %s\033[0m\n' "$(say '警告' 'Warning')" "$(say "$1" "$2")" >&2; }

while [ $# -gt 0 ]; do
    case "$1" in
        --purge)                        PURGE=1 ;;
        --keep-config|--from-installer) ;;
        --quiet)                        QUIET=1 ;;
        --lang=*)                       TAROMESH_LANG=${1#*=} ;;
        --lang)
            shift
            [ $# -gt 0 ] || { echo "--lang 缺少值 / missing value for --lang" >&2; exit 2; }
            TAROMESH_LANG=$1
            ;;
        -h|--help)
            echo "用法 / Usage: sudo sh $0 [--purge] [--lang=zh|en]"
            exit 0
            ;;
        *) echo "未知参数 / unknown option: $1" >&2; exit 2 ;;
    esac
    shift
done
detect_lang

# 解析脚本真实位置（可能是 /usr/local/sbin 下的符号链接）。
# Resolve the real script path (it may be a symlink in /usr/local/sbin).
resolve_self() {
    target=$0
    if command -v readlink >/dev/null 2>&1; then
        resolved=$(readlink -f "$target" 2>/dev/null || true)
        if [ -n "$resolved" ]; then target=$resolved; fi
    fi
    CDPATH= cd -- "$(dirname -- "$target")" && pwd
}
SCRIPT_DIR=$(resolve_self)

if [ -x "$SCRIPT_DIR/bin/clientd" ]; then
    PREFIX=$SCRIPT_DIR
fi

# 安装清单里记录了实际目录（支持自定义 --prefix/--data-dir）。
# The manifest records the actual directories used by the installer.
solve_manifest=""
for candidate in "$PREFIX/install.ini" "$DATA_DIR/install.ini" "$CONFIG_DIR/install.ini"; do
    if [ -f "$candidate" ]; then
        solve_manifest=$candidate
        break
    fi
done

ini_get() {
    [ -f "$1" ] || return 0
    sed -n "s/^$2=//p" "$1" | head -n 1
}

SERVICES="taromesh-clientd taromesh-clientweb"
if [ -n "$solve_manifest" ]; then
    manifest_prefix=$(ini_get "$solve_manifest" install_dir)
    manifest_config=$(ini_get "$solve_manifest" config)
    manifest_data=$(ini_get "$solve_manifest" data_dir)
    manifest_services=$(ini_get "$solve_manifest" services)
    if [ -n "$manifest_prefix" ]; then PREFIX=$manifest_prefix; fi
    if [ -n "$manifest_config" ]; then
        CONFIG_DIR=$(dirname "$manifest_config")
    fi
    if [ -n "$manifest_data" ]; then DATA_DIR=$manifest_data; fi
    if [ -n "$manifest_services" ]; then SERVICES=$manifest_services; fi
fi

case "$PREFIX" in
    /?*) ;;
    *) echo "$(say '拒绝删除非法安装目录' 'Refusing to delete invalid install directory'): $PREFIX" >&2; exit 1 ;;
esac
if [ "$PREFIX" = "/" ] || [ "$PREFIX" = "/opt" ] || [ "$PREFIX" = "/usr" ]; then
    echo "$(say '拒绝删除系统目录' 'Refusing to delete system directory'): $PREFIX" >&2
    exit 1
fi

log "卸载 $APP_NAME（程序目录 $PREFIX）" "Uninstalling $APP_NAME (program dir $PREFIX)"

# ---------------------------------------------------------------- 停止服务
detect_init() {
    if [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then
        INIT="systemd"
    elif command -v rc-update >/dev/null 2>&1 && [ -d /etc/init.d ]; then
        INIT="openrc"
    elif [ -d /etc/init.d ]; then
        INIT="sysv"
    else
        INIT="none"
    fi
}

detect_init
case "$INIT" in
    systemd)
        for service in $SERVICES; do
            systemctl stop "$service" 2>/dev/null || true
            systemctl disable "$service" 2>/dev/null || true
            rm -f "/etc/systemd/system/$service.service"
        done
        systemctl daemon-reload 2>/dev/null || true
        ;;
    openrc)
        for service in $SERVICES; do
            rc-service "$service" stop 2>/dev/null || true
            rc-update del "$service" default 2>/dev/null || true
            rm -f "/etc/init.d/$service"
        done
        ;;
    sysv)
        for service in $SERVICES; do
            if command -v service >/dev/null 2>&1; then
                service "$service" stop 2>/dev/null || true
            fi
            command -v update-rc.d >/dev/null 2>&1 && update-rc.d -f "$service" remove 2>/dev/null || true
            command -v chkconfig >/dev/null 2>&1 && chkconfig --del "$service" 2>/dev/null || true
            rm -f "/etc/init.d/$service"
        done
        ;;
esac

pkill -f "$PREFIX/bin/clientd" 2>/dev/null || true
pkill -f "$PREFIX/bin/client-web" 2>/dev/null || true
sleep 1

# ---------------------------------------------------------------- 删除文件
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
