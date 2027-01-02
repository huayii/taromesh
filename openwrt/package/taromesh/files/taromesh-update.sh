#!/bin/sh
# TaroMesh 自动更新（OpenWrt）：查询 web-server → 下载 .ipk 或整机固件 → 校验 → 安装。
#
# 用法：
#   taromesh-update check     只检查是否有新版本
#   taromesh-update apply     下载、校验并安装/刷写新版本
#
# 16MB flash 的 MIPS 机型装不下 taromesh IPK，改为读取 web-server 上的
# firmware-<board>.json，下载整机固件后执行 sysupgrade -c；其它 OpenWrt
# 机型继续走 IPK + opkg。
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
# 整机固件清单与固件文件由源站直出；update.taromesh.com 前面有 CDN，不能用它
# 拉取会随版本覆盖的固件 URL，否则可能拿到旧固件。
DEFAULT_FIRMWARE_BASE="https://dl.taromesh.com/api/v1/update/download/openwrt/migration"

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
    if [ -n "${TAROMESH_UPDATE_CURRENT_VERSION:-}" ]; then
        printf '%s' "$TAROMESH_UPDATE_CURRENT_VERSION"
        return 0
    fi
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
    # 同时兼容紧凑 JSON 和带缩进的 JSON（发布器的固件清单是 indent=2）。
    printf '%s' "$1" | sed -n 's/.*"'"$2"'"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n1
}

resolve_url() { # $1=base $2=清单里的 url
    case "$2" in
        http://*|https://*) printf '%s' "$2" ;;
        /*) printf '%s%s' "$1" "$2" ;;
        *) printf '%s/%s' "$1" "$2" ;;
    esac
}

version_lt() { # $1=当前版本 $2=候选版本；当前小于候选时返回 0
    [ "$1" = "$2" ] && return 1
    awk -v a="$1" -v b="$2" 'BEGIN {
        na = split(a, aa, "."); nb = split(b, bb, ".");
        n = na > nb ? na : nb;
        for (i = 1; i <= n; i++) {
            x = aa[i] + 0; y = bb[i] + 0;
            if (x < y) exit 0;
            if (x > y) exit 1;
        }
        exit 1;
    }'
}

# 16MB flash 的 MIPS 机型 overlay 装不下完整 taromesh IPK（约 6MB），
# 只能下载对应型号的整机固件再 sysupgrade。返回固件清单的型号键；不是
# 这些机型时返回空串，继续走原来的 IPK 更新流程。
firmware_board() {
    if [ -n "${TAROMESH_FIRMWARE_BOARD:-}" ]; then
        case "$TAROMESH_FIRMWARE_BOARD" in
            zbt-we826-16M|zbt-wg3526-16M|zbt-we1526|minibox-v1)
                printf '%s' "$TAROMESH_FIRMWARE_BOARD" ;;
            *) : ;;
        esac
        return 0
    fi
    board=""; model=""; machine=""; target=""
    if [ -r /tmp/sysinfo/board_name ]; then board="$(cat /tmp/sysinfo/board_name 2>/dev/null)"; fi
    if [ -r /tmp/sysinfo/model ]; then model="$(cat /tmp/sysinfo/model 2>/dev/null)"; fi
    machine="$(grep -m1 -E '^(machine|Hardware)' /proc/cpuinfo 2>/dev/null | cut -d: -f2- | tr -d '\r')"
    if [ -r "$OPENWRT_RELEASE_FILE" ]; then
        target="$(grep -m1 '^DISTRIB_TARGET=' "$OPENWRT_RELEASE_FILE" 2>/dev/null | cut -d= -f2- | tr -d "'\r")"
    fi
    all="$board $model $machine $target"
    case "$all" in
        *zbt-we826*|*ZBT-WE826*|*WE826*) printf 'zbt-we826-16M' ;;
        *zbt-wg3526*|*ZBT-WG3526*|*WG3526*) printf 'zbt-wg3526-16M' ;;
        *zbt-we1526*|*ZBT-WE1526*|*WE1526*) printf 'zbt-we1526' ;;
        *minibox*|*MiniBox*) printf 'minibox-v1' ;;
        *) : ;;
    esac
}

firmware_update() { # $1=固件清单型号键 $2=check|apply
    fwdev="$1"; fwmode="$2"
    ver="$(current_version)"; [ -n "$ver" ] || ver="0.0.0"
    manifest="${TAROMESH_FIRMWARE_MANIFEST_URL:-$FIRMWARE_BASE/firmware-$fwdev.json}"
    manifest_file="/tmp/taromesh-firmware-manifest.$$.json"
    if ! fetch "$manifest" "$manifest_file"; then
        log "查询固件更新失败：$manifest"
        rm -f "$manifest_file"
        return 1
    fi
    manifest_json="$(cat "$manifest_file")"
    rm -f "$manifest_file"
    latest="$(json_field "$manifest_json" latest_version)"
    url="$(json_field "$manifest_json" url)"
    sha="$(json_field "$manifest_json" sha256)"
    notes="$(json_field "$manifest_json" notes)"
    if [ -z "$latest" ] || [ -z "$url" ] || [ -z "$sha" ]; then
        log "固件更新清单不完整"
        return 1
    fi
    if ! version_lt "$ver" "$latest"; then
        if [ "$fwmode" != "apply" ]; then
            printf '{"update_available":false,"latest_version":"%s","message":"已是最新版本"}\n' "$latest" > "$TMP_CHECK"
        fi
        log "已是最新版本（$ver）"
        return 0
    fi
    dl="$(resolve_url "$FIRMWARE_BASE" "$url")"
    if [ "$fwmode" != "apply" ]; then
        printf '{"update_available":true,"latest_version":"%s","url":"%s","sha256":"%s","notes":"%s","upgrade_mode":"sysupgrade"}\n' \
            "$latest" "$dl" "$sha" "$notes" > "$TMP_CHECK"
        log "发现新版本 $latest（当前 $ver，整机固件）；执行 taromesh-update apply 升级"
        return 0
    fi
    need="$(printf '%s' "$manifest_json" | sed -n 's/.*"size"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' | head -n1)"
    free_kb="$(df -Pk /tmp 2>/dev/null | awk 'NR==2 {print $4}')"
    if [ -n "$need" ] && [ -n "$free_kb" ] && [ "$need" -gt "$((free_kb * 1024))" ]; then
        log "临时空间不足：固件需要 $need 字节，/tmp 仅剩 $free_kb KB"
        return 1
    fi
    target="/tmp/taromesh-firmware-$latest.bin"
    log "下载整机固件 $dl"
    if ! fetch "$dl" "$target"; then
        log "整机固件下载失败"
        rm -f "$target"
        return 1
    fi
    actual="$(sha256sum "$target" | awk '{print $1}')"
    if [ "$actual" != "$sha" ]; then
        log "整机固件 SHA-256 校验失败（期望 $sha，实际 $actual），已中止"
        rm -f "$target"
        return 1
    fi
    log "整机固件校验通过，开始 sysupgrade（保留配置）"
    if sysupgrade -c "$target"; then
        log "固件升级已启动，设备将重启"
        return 0
    else
        rc=$?
        log "整机固件升级启动失败（rc=$rc）"
        rm -f "$target"
        return "$rc"
    fi
}

BASE="$(base_url)"
if [ -z "$BASE" ]; then
    log "自动更新地址解析失败（TAROMESH_AUTO_UPDATE / auto_update_url）"
    exit 2
fi
BASE="$(printf '%s' "$BASE" | sed 's:/*$::')"
FIRMWARE_BASE="${TAROMESH_FIRMWARE_BASE:-$DEFAULT_FIRMWARE_BASE}"
FIRMWARE_BASE="$(printf '%s' "$FIRMWARE_BASE" | sed 's:/*$::')"

# 守护进程的检查接口传入独立临时文件，避免并发请求/定时任务互相覆盖；
# 命令行单独执行时仍用原来的固定文件。
TMP_CHECK="${TAROMESH_UPDATE_CHECK_FILE:-/tmp/taromesh-update.check.json}"

# 16MB 路由器：下载整机固件，不再尝试安装装不下的 taromesh IPK。
FIRMWARE_BOARD="$(firmware_board)"
if [ -n "$FIRMWARE_BOARD" ]; then
    if [ "$MODE" = "apply" ]; then
        firmware_update "$FIRMWARE_BOARD" apply
    else
        firmware_update "$FIRMWARE_BOARD" check
    fi
    exit $?
fi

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
