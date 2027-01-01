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
OPENWRT_RELEASE_FILE="${TAROMESH_UPDATE_OPENWRT_RELEASE:-/etc/openwrt_release}"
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

detect_opkg_arch() {
    # opkg print-architecture: 取最高优先级的目标架构（忽略 all/noarch）。
    opkg print-architecture 2>/dev/null \
        | awk '$1=="arch" && $2!="all" && $2!="noarch" { p=$3+0; if (p>max || max=="") { max=p; a=$2 } } END { if (a!="") print a }'
}

openwrt_runtime() {
    rel=""
    if [ -f "$OPENWRT_RELEASE_FILE" ]; then
        rel=$(sed -n "s/^DISTRIB_RELEASE=['\"]\{0,1\}\([^'\"]*\).*/\1/p" "$OPENWRT_RELEASE_FILE" 2>/dev/null | head -n1)
    fi
    major_minor=$(printf '%s' "$rel" | sed -n 's/^\([0-9][0-9]*\.[0-9][0-9]*\).*/\1/p')
    [ -n "$major_minor" ] || return 0
    printf 'openwrt-%s' "$major_minor"
}

installed_variant() {
    # 与 init 脚本一致：/usr/bin/taromesh 存在时优先 plain；否则压缩安装。
    if [ -x /usr/bin/taromesh ]; then
        printf 'ipk-plain'
    elif [ -f /usr/lib/taromesh/taromesh.gz ]; then
        printf 'ipk-compressed'
    fi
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
OPKG_ARCH="${TAROMESH_UPDATE_OPKG_ARCH-$(detect_opkg_arch)}"
RUNTIME="${TAROMESH_UPDATE_RUNTIME-$(openwrt_runtime)}"
VARIANT="${TAROMESH_UPDATE_VARIANT-$(installed_variant)}"
ARCH_FOR_QUERY="$OPKG_ARCH"
[ -n "$ARCH_FOR_QUERY" ] || ARCH_FOR_QUERY="$(arch)"
ENDPOINT="$BASE/api/v1/update/check?platform=openwrt&arch=$ARCH_FOR_QUERY&channel=stable&current_version=$VER"
if [ -n "$RUNTIME" ]; then
    ENDPOINT="$ENDPOINT&runtime=$RUNTIME&install_kind=opkg"
    [ -n "$VARIANT" ] && ENDPOINT="$ENDPOINT&variant=$VARIANT"
fi

# 守护进程的检查接口传入独立临时文件，避免并发请求/定时任务互相覆盖；
# 命令行单独执行时仍用原来的固定文件。
TMP_CHECK="${TAROMESH_UPDATE_CHECK_FILE:-/tmp/taromesh-update.check.json}"
if ! fetch "$ENDPOINT" "$TMP_CHECK"; then
    log "查询更新失败：$ENDPOINT"
    exit 1
fi
CHECK="$(cat "$TMP_CHECK")"

if ! printf '%s' "$CHECK" | grep -q '"update_available":true'; then
    MSG="$(json_field "$CHECK" message)"
    if [ -n "$MSG" ]; then
        log "没有兼容的更新包：$MSG"
    else
        log "已是最新版本（$VER）"
    fi
    exit 0
fi

LATEST="$(json_field "$CHECK" latest_version)"
URL="$(json_field "$CHECK" url)"
SHA="$(json_field "$CHECK" sha256)"
[ -n "$URL" ] || { log "清单缺少下载地址"; exit 1; }

# 新协议：runtime 已知时必须由服务端精确匹配；不拿 runtime/安装形态不明的包冒险。
if [ -n "$RUNTIME" ]; then
    RESP_RUNTIME="$(json_field "$CHECK" runtime)"
    RESP_MODE="$(json_field "$CHECK" upgrade_mode)"
    RESP_VARIANT="$(json_field "$CHECK" variant)"
    if [ -z "$RESP_RUNTIME" ]; then
        if [ "${TAROMESH_UPDATE_ALLOW_LEGACY:-0}" = "1" ]; then
            log "警告：服务端未提供 runtime，按 TAROMESH_UPDATE_ALLOW_LEGACY=1 继续"
        else
            log "服务端未提供 runtime 字段，拒绝自动安装（请先升级更新服务或设置 TAROMESH_UPDATE_ALLOW_LEGACY=1）"
            exit 1
        fi
    elif [ "$RESP_RUNTIME" != "$RUNTIME" ]; then
        log "运行时基线不匹配（本机 $RUNTIME，清单 $RESP_RUNTIME），拒绝安装"
        exit 1
    fi
    if [ -n "$RESP_MODE" ] && [ "$RESP_MODE" != "opkg" ]; then
        log "清单升级方式为 $RESP_MODE，不是 opkg，拒绝安装"
        exit 1
    fi
    if [ -n "$RESP_VARIANT" ] && [ "${RESP_VARIANT#ipk-}" = "$RESP_VARIANT" ]; then
        log "清单变体 $RESP_VARIANT 不是 IPK，拒绝安装"
        exit 1
    fi
fi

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
