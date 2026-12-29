#!/bin/sh
# TaroMesh 自动更新（OpenWrt）：查询 web-server → 下载 .ipk → 校验 SHA-256 → opkg 安装。
#
# 用法：
#   taromesh-update check     只检查是否有新版本
#   taromesh-update apply     下载、校验并安装新版本
#
# 更新基地址（与桌面端同源）：TAROMESH_AUTO_UPDATE 环境变量 >
#   [Service] auto_update_url > 官方更新入口默认地址。
#   独立部署也走官方入口，避免自建 web-server 版本滞后导致更新失效。
#
# 定时检查（可选）：在 /etc/crontabs/root 加一行
#   0 4 * * * /usr/sbin/taromesh-update check
#
# 设计红线：本脚本完全在 Rust 数据面之外运行，更新不影响组网/远程桌面。

set -eu

CONFIG="${TAROMESH_CONFIG:-/etc/taromesh/config.ini}"
LOG="${TAROMESH_UPDATE_LOG:-/tmp/taromesh-update.log}"
MODE="${1:-check}"

log() { echo "$(date '+%Y-%m-%d %H:%M:%S') $*"; }

# 读 [Service] 段的某个键（空行/注释自然匹配不到）。
config_value() { # $1=key
    [ -f "$CONFIG" ] || return 0
    awk -v key="$1" '
        /^\[/ { sect=$0 }
        sect=="[Service]" && index($0, key "=") == 1 {
            sub("^" key "=", ""); gsub(/\r/, ""); print; exit
        }
    ' "$CONFIG"
}

# 官方更新入口对外地址（与 Rust DEFAULT_UPDATE_BASE_URL 一致）。
DEFAULT_UPDATE_BASE_URL="https://update.taromesh.com"

# 更新基地址：env > auto_update_url > 官方更新入口。
base_url() {
    if [ -n "${TAROMESH_AUTO_UPDATE:-}" ]; then
        printf '%s' "$TAROMESH_AUTO_UPDATE"
        return 0
    fi
    explicit="$(config_value auto_update_url | sed 's:/*$::')"
    # 存量配置里的旧默认地址（官网主域）视同未配置，迁移到新默认入口。
    if [ -n "$explicit" ] && [ "$explicit" != "https://www.taromesh.com" ]; then
        printf '%s' "$explicit"
        return 0
    fi
    printf '%s' "$DEFAULT_UPDATE_BASE_URL"
}

arch() {
    case "$(uname -m)" in
        aarch64|arm64) echo "aarch64" ;;
        mips*) echo "mips" ;;
        arm*) echo "arm" ;;
        x86_64) echo "x86_64" ;;
        *) uname -m ;;
    esac
}

current_version() {
    # opkg 版本形如 0.1.0-1，去掉尾部的 -<release> 得到语义版本。
    opkg list-installed taromesh 2>/dev/null \
        | awk '{print $3}' | head -n1 | sed 's/-[0-9]*$//'
}

fetch() { # $1=url $2=输出文件
    if command -v uclient-fetch >/dev/null 2>&1; then
        uclient-fetch -q -O "$2" "$1"
    elif command -v curl >/dev/null 2>&1; then
        curl -fsSL -o "$2" "$1"
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$2" "$1"
    else
        log "缺少下载工具（uclient-fetch/curl/wget 均不可用）"; return 1
    fi
}

json_field() { # $1=json文本 $2=键名
    printf '%s' "$1" | sed -n 's/.*"'"$2"'":"\([^"]*\)".*/\1/p' | head -n1
}

resolve_url() { # $1=base $2=清单里的 url
    case "$2" in
        http://*|https://*) printf '%s' "$2" ;;
        /*) printf '%s%s' "$1" "$2" ;;
        *) printf '%s/%s' "$1" "$2" ;;
    esac
}

BASE="$(base_url)"
if [ -z "$BASE" ]; then
    log "自动更新地址解析失败（TAROMESH_AUTO_UPDATE / auto_update_url）"
    exit 2
fi
BASE="$(printf '%s' "$BASE" | sed 's:/*$::')"

VER="$(current_version)"
[ -n "$VER" ] || VER="0.0.0"
ENDPOINT="$BASE/api/v1/update/check?platform=openwrt&arch=$(arch)&channel=stable&current_version=$VER"

# 守护进程的检查接口传入独立临时文件，避免并发请求/定时任务互相覆盖；
# 命令行单独执行时仍用原来的固定文件。
TMP_CHECK="${TAROMESH_UPDATE_CHECK_FILE:-/tmp/taromesh-update.check.json}"
if ! fetch "$ENDPOINT" "$TMP_CHECK"; then
    log "查询更新失败：$ENDPOINT"
    exit 1
fi
CHECK="$(cat "$TMP_CHECK")"

if ! printf '%s' "$CHECK" | grep -q '"update_available":true'; then
    log "已是最新版本（$VER）"
    exit 0
fi

LATEST="$(json_field "$CHECK" latest_version)"
URL="$(json_field "$CHECK" url)"
SHA="$(json_field "$CHECK" sha256)"
[ -n "$URL" ] || { log "清单缺少下载地址"; exit 1; }

if [ "$MODE" != "apply" ]; then
    log "发现新版本 $LATEST（当前 $VER）；执行 taromesh-update apply 安装"
    exit 0
fi

DL="$(resolve_url "$BASE" "$URL")"
IPK="/tmp/taromesh-update.ipk"
log "下载 $DL"
if ! fetch "$DL" "$IPK"; then
    log "下载失败"; exit 1
fi

if [ -n "$SHA" ]; then
    ACTUAL="$(sha256sum "$IPK" | awk '{print $1}')"
    if [ "$ACTUAL" != "$SHA" ]; then
        log "SHA-256 校验失败（期望 $SHA，实际 $ACTUAL），已中止"
        rm -f "$IPK"
        exit 1
    fi
fi

log "安装 $IPK"
if opkg install "$IPK"; then
    log "安装完成，重启服务"
    /etc/init.d/taromesh restart 2>/dev/null || true
    rm -f "$IPK"
    log "更新完成：$LATEST"
else
    log "opkg 安装失败"
    rm -f "$IPK"
    exit 1
fi
