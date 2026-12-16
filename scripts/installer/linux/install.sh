#!/bin/sh
# TaroMesh Linux 安装程序 / TaroMesh Linux Installer
#
# 支持 systemd / OpenRC / SysV init 三类发行版；按 apt/dnf/yum/zypper/
# pacman/apk/opkg 自动安装运行依赖。二进制是 musl 全静态，glibc 版本无关。
#
# Supports systemd / OpenRC / SysV init, and installs runtime dependencies via
# apt/dnf/yum/zypper/pacman/apk/opkg. Binaries are statically linked (musl).
#
# 用法 / Usage:
#   sudo ./install.sh
#   sudo sh taromesh-<版本>-linux-x86_64.run
#   sudo ./install.sh --prefix=/opt/taromesh --skip-deps --lang=en
#
# 行为 / Behavior:
#   * 只通过安装清单 / 本程序目录判断“已安装”，绿色解压目录不算；
#     Only the install manifest / previous install dir counts as installed;
#     a green (portable) copy is ignored.
#   * 已安装时先卸载旧程序，配置文件与数据保留（不覆盖）；
#     Previous install is uninstalled first; config/data are preserved.
#   * 安装后注册并启动服务；
#     Registers and starts services.
#   * 卸载：sudo /opt/taromesh/uninstall.sh（默认保留配置/数据）。
#     Uninstall: sudo /opt/taromesh/uninstall.sh (keeps config/data).

set -eu

APP_NAME="TaroMesh"
SERVICE_USER="taromesh"
PREFIX="/opt/taromesh"
CONFIG_DIR="/etc/taromesh"
DATA_DIR="/var/lib/taromesh"
SKIP_DEPS=0
NO_SERVICE=0
LANG_CODE="en"

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
PKG_DIR=$SCRIPT_DIR
SOURCE_DIR="$PKG_DIR/bin"
VERSION=$(cat "$PKG_DIR/VERSION" 2>/dev/null || echo "unknown")
PKG_ARCH=$(cat "$PKG_DIR/ARCH" 2>/dev/null || echo "")

# 提权必须在解析参数之前完成：否则 shift 过的 $@ 会丢掉 --prefix 等选项。
# Elevate before parsing so the original arguments are preserved.
if [ "$(id -u)" -ne 0 ]; then
    if command -v sudo >/dev/null 2>&1; then
        printf '需要 root 权限 / root privileges required; re-running with sudo...\n'
        exec sudo -- sh "$0" "$@"
    fi
    printf '安装失败 / Installation failed: 请以 root 运行 / run as root: sudo sh %s\n' "$0" >&2
    exit 1
fi

detect_lang() {
    value=${TAROMESH_LANG:-${LC_ALL:-${LANG:-}}}
    case "$value" in
        zh|zh_*|zh-*|*_CN*|*_cn*) LANG_CODE="zh" ;;
        *) LANG_CODE="en" ;;
    esac
}

# say <中文> <English>：按当前语言返回一条消息。
say() {
    if [ "$LANG_CODE" = "zh" ]; then
        printf '%s' "$1"
    else
        printf '%s' "$2"
    fi
}

log()  { printf '\033[1;36m== %s\033[0m\n' "$(say "$1" "$2")"; }
info() { printf '   %s\n' "$(say "$1" "$2")"; }
warn() { printf '\033[1;33m%s: %s\033[0m\n' "$(say '警告' 'Warning')" "$(say "$1" "$2")" >&2; }
die()  { printf '\033[1;31m%s: %s\033[0m\n' "$(say '安装失败' 'Installation failed')" "$(say "$1" "$2")" >&2; exit 1; }

usage() {
    cat <<EOF
$APP_NAME Linux $(say '安装程序' 'installer')

$(say '用法' 'Usage'): sudo sh $0 [$(say '选项' 'options')]

  --prefix=DIR       $(say '程序安装目录' 'program directory') (default $PREFIX)
  --config-dir=DIR   $(say '配置目录' 'config directory') (default $CONFIG_DIR)
  --data-dir=DIR     $(say '数据目录' 'data directory') (default $DATA_DIR)
  --skip-deps        $(say '不安装系统依赖' 'skip system dependencies')
  --no-service       $(say '只安装文件，不注册服务' 'install files only, no service')
  --lang=zh|en       $(say '界面语言' 'UI language')
  -h, --help         $(say '显示帮助' 'show this help')
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        --prefix=*)      PREFIX=${1#*=} ;;
        --config-dir=*)  CONFIG_DIR=${1#*=} ;;
        --data-dir=*)    DATA_DIR=${1#*=} ;;
        --skip-deps)     SKIP_DEPS=1 ;;
        --no-service)    NO_SERVICE=1 ;;
        --lang=*)        TAROMESH_LANG=${1#*=} ;;
        --lang)
            shift
            [ $# -gt 0 ] || die "--lang 缺少值 / missing value for --lang" "--lang 缺少值 / missing value for --lang"
            TAROMESH_LANG=$1
            ;;
        -h|--help)       detect_lang; usage; exit 0 ;;
        *)               detect_lang; die "未知参数 / unknown option: $1" "未知参数 / unknown option: $1" ;;
    esac
    shift
done
detect_lang

case "$PREFIX" in
    /?*) ;;
    *) die "--prefix 必须是绝对路径 / --prefix must be an absolute path" "--prefix 必须是绝对路径 / --prefix must be an absolute path" ;;
esac
case "$CONFIG_DIR" in
    /?*) ;;
    *) die "--config-dir 必须是绝对路径 / --config-dir must be an absolute path" "--config-dir 必须是绝对路径 / --config-dir must be an absolute path" ;;
esac
case "$DATA_DIR" in
    /?*) ;;
    *) die "--data-dir 必须是绝对路径 / --data-dir must be an absolute path" "--data-dir 必须是绝对路径 / --data-dir must be an absolute path" ;;
esac

MANIFEST="$DATA_DIR/install.ini"
CONFIG_FILE="$CONFIG_DIR/config.ini"
INIT="none"
SERVICES="taromesh-clientd taromesh-clientweb"
RUN_USER="$SERVICE_USER"

# ---------------------------------------------------------------- 架构 / arch
ARCH=$(uname -m)
case "$ARCH" in
    x86_64|amd64)   ARCH="x86_64" ;;
    aarch64|arm64)  ARCH="aarch64" ;;
    armv7l|armv7)   ARCH="armv7" ;;
esac
if [ -n "$PKG_ARCH" ] && [ "$PKG_ARCH" != "$ARCH" ]; then
    die "安装包架构是 $PKG_ARCH，当前系统是 $ARCH" \
        "package architecture is $PKG_ARCH but this system is $ARCH"
fi

# ---------------------------------------------------------------- 包管理器
PKG_MANAGER=""
detect_pkg_manager() {
    for manager in apt-get dnf yum zypper pacman apk opkg; do
        if command -v "$manager" >/dev/null 2>&1; then
            PKG_MANAGER=$manager
            return 0
        fi
    done
    PKG_MANAGER="none"
}

# 静态二进制只需要 CA 证书；安装包若额外带动态链接的桌面客户端
# （bin/client），再补 XCB/ALSA/FFmpeg 运行库。
dependency_packages() {
    rdp=0
    if [ -x "$SOURCE_DIR/client" ]; then
        rdp=1
    fi
    case "$PKG_MANAGER" in
        apt-get)
            echo "ca-certificates"
            if [ "$rdp" = 1 ]; then
                echo "libxcb1 libxcb-shm0 libxcb-randr0 libxkbcommon0 libasound2 ffmpeg"
            fi
            ;;
        dnf|yum)
            echo "ca-certificates"
            if [ "$rdp" = 1 ]; then
                echo "libxcb libxkbcommon alsa-lib ffmpeg"
            fi
            ;;
        zypper)
            echo "ca-certificates"
            if [ "$rdp" = 1 ]; then
                echo "libxcb1 libxkbcommon0 libasound2 ffmpeg"
            fi
            ;;
        pacman|apk)
            echo "ca-certificates"
            if [ "$rdp" = 1 ]; then
                echo "libxcb libxkbcommon alsa-lib ffmpeg"
            fi
            ;;
        opkg)
            echo "ca-certificates"
            ;;
    esac
    return 0
}

install_dependencies() {
    if [ "$SKIP_DEPS" = 1 ]; then
        info "按 --skip-deps 跳过系统依赖安装" "Skipping system dependencies (--skip-deps)"
        return 0
    fi
    detect_pkg_manager
    if [ "$PKG_MANAGER" = "none" ]; then
        warn "未识别的包管理器，跳过依赖安装" "Unknown package manager; skipping dependencies"
        return 0
    fi
    packages=$(dependency_packages | tr '\n' ' ')
    [ -n "$packages" ] || return 0
    info "使用 $PKG_MANAGER 安装依赖：$packages" "Installing dependencies via $PKG_MANAGER: $packages"
    case "$PKG_MANAGER" in
        apt-get)
            export DEBIAN_FRONTEND=noninteractive
            apt-get update -y || warn "apt-get update 失败，继续" "apt-get update failed; continuing"
            # shellcheck disable=SC2086
            apt-get install -y --no-install-recommends $packages || warn "部分依赖安装失败，继续" "some dependencies failed to install; continuing"
            ;;
        dnf)    dnf install -y $packages || warn "部分依赖安装失败，继续" "some dependencies failed to install; continuing" ;;
        yum)    yum install -y $packages || warn "部分依赖安装失败，继续" "some dependencies failed to install; continuing" ;;
        zypper) zypper --non-interactive install -y $packages || warn "部分依赖安装失败，继续" "some dependencies failed to install; continuing" ;;
        pacman) pacman -Sy --noconfirm --needed $packages || warn "部分依赖安装失败，继续" "some dependencies failed to install; continuing" ;;
        apk)    apk add --no-cache $packages || warn "部分依赖安装失败，继续" "some dependencies failed to install; continuing" ;;
        opkg)   opkg update || true; opkg install $packages || warn "部分依赖安装失败，继续" "some dependencies failed to install; continuing" ;;
    esac
}

# ---------------------------------------------------------------- init 系统
detect_init() {
    if [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then
        INIT="systemd"
    elif command -v rc-update >/dev/null 2>&1 && [ -d /etc/init.d ]; then
        INIT="openrc"
    elif command -v update-rc.d >/dev/null 2>&1 || command -v chkconfig >/dev/null 2>&1 || [ -d /etc/init.d ]; then
        INIT="sysv"
    else
        INIT="none"
    fi
}

ensure_service_user() {
    if id "$SERVICE_USER" >/dev/null 2>&1; then
        return 0
    fi
    if command -v useradd >/dev/null 2>&1; then
        useradd --system --home-dir "$DATA_DIR" --shell /usr/sbin/nologin "$SERVICE_USER" 2>/dev/null ||
            useradd -r -d "$DATA_DIR" -s /sbin/nologin "$SERVICE_USER" 2>/dev/null || true
    elif command -v adduser >/dev/null 2>&1; then
        adduser -S -D -H -h "$DATA_DIR" -s /sbin/nologin "$SERVICE_USER" 2>/dev/null || true
    fi
    if ! id "$SERVICE_USER" >/dev/null 2>&1; then
        warn "无法创建系统用户 $SERVICE_USER；服务将回退为 root 运行" \
            "Could not create system user $SERVICE_USER; services will run as root"
        RUN_USER="root"
    fi
}

# ---------------------------------------------------------------- 旧安装检测
ini_get() {
    [ -f "$1" ] || return 0
    sed -n "s/^$2=//p" "$1" | head -n 1
}

detect_previous() {
    OLD_PREFIX=""
    if [ -f "$MANIFEST" ]; then
        OLD_PREFIX=$(ini_get "$MANIFEST" install_dir)
    fi
    if [ -z "$OLD_PREFIX" ] && [ -x "$PREFIX/uninstall.sh" ] && [ -f "$PREFIX/bin/clientd" ]; then
        OLD_PREFIX="$PREFIX"
    fi
    if [ -z "$OLD_PREFIX" ]; then
        for unit in /etc/systemd/system/taromesh-clientd.service /etc/init.d/taromesh-clientd; do
            if [ -e "$unit" ]; then
                OLD_PREFIX="$PREFIX"
                break
            fi
        done
    fi
}

remove_previous() {
    [ -n "$OLD_PREFIX" ] || return 0
    log "检测到已安装的 $APP_NAME（$OLD_PREFIX），先卸载旧程序（配置与数据保留）" \
        "Existing $APP_NAME found at $OLD_PREFIX; uninstalling old program (config/data preserved)"
    if [ -x "$OLD_PREFIX/uninstall.sh" ]; then
        "$OLD_PREFIX/uninstall.sh" --keep-config --from-installer || warn "旧版本卸载返回非零，继续安装" "old uninstaller returned non-zero; continuing"
    else
        stop_services || true
        rm -rf "$OLD_PREFIX"
    fi
}

# ---------------------------------------------------------------- 服务管理
stop_services() {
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
}

write_systemd_service() {
    name=$1
    description=$2
    exec_start=$3
    after=$4
    unit="/etc/systemd/system/$name.service"
    cat > "$unit" <<EOF
[Unit]
Description=$description
After=network-online.target $after
Wants=network-online.target

[Service]
Type=simple
User=$RUN_USER
Group=$RUN_USER
Environment=HOME=$DATA_DIR
Environment=TAROMESH_LOG_FILE=$DATA_DIR/$name.log
Environment=TAROMESH_LOG=info
WorkingDirectory=$DATA_DIR
ExecStart=$exec_start
Restart=on-failure
RestartSec=3
EOF
    if [ "$RUN_USER" != "root" ]; then
        cat >> "$unit" <<EOF
AmbientCapabilities=CAP_NET_ADMIN CAP_NET_RAW
CapabilityBoundingSet=CAP_NET_ADMIN CAP_NET_RAW
EOF
    fi
    cat >> "$unit" <<EOF

[Install]
WantedBy=multi-user.target
EOF
    chmod 0644 "$unit"
}

write_openrc_service() {
    name=$1
    description=$2
    binary=$3
    binary_args=$4
    script="/etc/init.d/$name"
    cat > "$script" <<EOF
#!/sbin/openrc-run
name="$description"
command="$binary"
command_args="$binary_args"
command_background=true
pidfile="/run/$name.pid"
command_user="root:root"
depend() { need net; }
EOF
    chmod 0755 "$script"
}

write_sysv_service() {
    name=$1
    description=$2
    daemon=$3
    daemon_args=$4
    script="/etc/init.d/$name"
    cat > "$script" <<EOF
#!/bin/sh
### BEGIN INIT INFO
# Provides:          $name
# Required-Start:    \$network \$remote_fs
# Required-Stop:     \$network \$remote_fs
# Default-Start:     2 3 4 5
# Default-Stop:      0 1 6
# Short-Description: $description
### END INIT INFO
DAEMON="$daemon"
DAEMON_ARGS="$daemon_args"
PIDFILE="/run/$name.pid"

case "\$1" in
    start)
        if command -v start-stop-daemon >/dev/null 2>&1; then
            start-stop-daemon --start --quiet --background --make-pidfile --pidfile "\$PIDFILE" \\
                --exec "\$DAEMON" -- \$DAEMON_ARGS
        else
            HOME="$DATA_DIR" nohup "\$DAEMON" \$DAEMON_ARGS >>"$DATA_DIR/$name.log" 2>&1 &
            echo \$! > "\$PIDFILE"
        fi
        ;;
    stop)
        if command -v start-stop-daemon >/dev/null 2>&1; then
            start-stop-daemon --stop --quiet --pidfile "\$PIDFILE" --retry 5 || true
        elif [ -f "\$PIDFILE" ]; then
            kill "\$(cat "\$PIDFILE")" 2>/dev/null || true
        fi
        rm -f "\$PIDFILE"
        ;;
    restart)
        "\$0" stop
        sleep 1
        "\$0" start
        ;;
    status)
        [ -f "\$PIDFILE" ] && kill -0 "\$(cat "\$PIDFILE")" 2>/dev/null
        ;;
    *)
        echo "用法 / Usage: \$0 {start|stop|restart|status}"
        exit 2
        ;;
esac
EOF
    chmod 0755 "$script"
}

register_services() {
    if [ "$NO_SERVICE" = 1 ]; then
        info "按 --no-service 跳过服务注册" "Skipping service registration (--no-service)"
        return 0
    fi
    if [ ! -x "$PREFIX/bin/clientd" ]; then
        warn "安装包没有 clientd，跳过服务注册" "clientd missing from package; skipping service registration"
        return 0
    fi
    detect_init
    case "$INIT" in
        systemd)
            log "注册 systemd 服务" "Registering systemd services"
            write_systemd_service "taromesh-clientd" "$APP_NAME 组网与发布守护进程" \
                "$PREFIX/bin/clientd --config $CONFIG_FILE --home $DATA_DIR" ""
            if [ -x "$PREFIX/bin/client-web" ]; then
                write_systemd_service "taromesh-clientweb" "$APP_NAME Web 管理界面" \
                    "$PREFIX/bin/client-web --config $CONFIG_FILE --home $DATA_DIR" "taromesh-clientd.service"
            fi
            systemctl daemon-reload || warn "systemctl daemon-reload 失败" "systemctl daemon-reload failed"
            if [ -x "$PREFIX/bin/client-web" ]; then
                systemctl enable --now taromesh-clientd taromesh-clientweb ||
                    warn "服务启动失败，请检查日志" "services failed to start; check logs"
            else
                systemctl enable --now taromesh-clientd ||
                    warn "服务启动失败，请检查日志" "service failed to start; check logs"
            fi
            ;;
        openrc)
            log "注册 OpenRC 服务" "Registering OpenRC services"
            # OpenRC 不支持 AmbientCapabilities：以 root 运行才能建 TUN。
            write_openrc_service "taromesh-clientd" "$APP_NAME clientd" \
                "$PREFIX/bin/clientd" "--config $CONFIG_FILE --home $DATA_DIR"
            rc-update add taromesh-clientd default 2>/dev/null || true
            rc-service taromesh-clientd start || warn "taromesh-clientd 启动失败，请检查日志" "taromesh-clientd failed to start; check logs"
            if [ -x "$PREFIX/bin/client-web" ]; then
                write_openrc_service "taromesh-clientweb" "$APP_NAME client-web" \
                    "$PREFIX/bin/client-web" "--config $CONFIG_FILE --home $DATA_DIR"
                rc-update add taromesh-clientweb default 2>/dev/null || true
                rc-service taromesh-clientweb start || warn "taromesh-clientweb 启动失败" "taromesh-clientweb failed to start"
            fi
            ;;
        sysv)
            log "注册 SysV init 服务" "Registering SysV init services"
            write_sysv_service "taromesh-clientd" "$APP_NAME clientd" \
                "$PREFIX/bin/clientd" "--config $CONFIG_FILE --home $DATA_DIR"
            if command -v update-rc.d >/dev/null 2>&1; then
                update-rc.d taromesh-clientd defaults 2>/dev/null || true
            elif command -v chkconfig >/dev/null 2>&1; then
                chkconfig --add taromesh-clientd 2>/dev/null || true
            fi
            /etc/init.d/taromesh-clientd start || warn "taromesh-clientd 启动失败" "taromesh-clientd failed to start"
            if [ -x "$PREFIX/bin/client-web" ]; then
                write_sysv_service "taromesh-clientweb" "$APP_NAME client-web" \
                    "$PREFIX/bin/client-web" "--config $CONFIG_FILE --home $DATA_DIR"
                if command -v update-rc.d >/dev/null 2>&1; then
                    update-rc.d taromesh-clientweb defaults 2>/dev/null || true
                elif command -v chkconfig >/dev/null 2>&1; then
                    chkconfig --add taromesh-clientweb 2>/dev/null || true
                fi
                /etc/init.d/taromesh-clientweb start || warn "taromesh-clientweb 启动失败" "taromesh-clientweb failed to start"
            fi
            ;;
        none)
            warn "未找到 systemd/OpenRC/SysV，未注册服务" "No systemd/OpenRC/SysV found; service was not registered"
            info "手动启动 / start manually：HOME=$DATA_DIR $PREFIX/bin/clientd --config $CONFIG_FILE --home $DATA_DIR" \
                "start manually: HOME=$DATA_DIR $PREFIX/bin/clientd --config $CONFIG_FILE --home $DATA_DIR"
            ;;
    esac
}

# ---------------------------------------------------------------- 主流程
log "$APP_NAME Linux 安装程序（版本 $VERSION，架构 $ARCH）" \
    "$APP_NAME Linux installer (version $VERSION, arch $ARCH)"
info "程序目录 / program dir: $PREFIX" "program dir: $PREFIX"
info "配置目录 / config dir: $CONFIG_DIR" "config dir: $CONFIG_DIR"
info "数据目录 / data dir: $DATA_DIR" "data dir: $DATA_DIR"

[ -d "$PKG_DIR/bin" ] || die "安装包不完整：缺少 bin/ 目录" "Incomplete package: bin/ is missing"
[ -f "$SOURCE_DIR/clientd" ] || die "安装包不完整：缺少 bin/clientd" "Incomplete package: bin/clientd is missing"

detect_init
detect_previous
remove_previous
install_dependencies
ensure_service_user
stop_services

log "安装程序文件" "Installing program files"
install -d -m 0755 "$PREFIX" "$PREFIX/bin"
for binary in clientd client-web client web-server signal; do
    if [ -f "$SOURCE_DIR/$binary" ]; then
        install -m 0755 "$SOURCE_DIR/$binary" "$PREFIX/bin/$binary"
        info "$PREFIX/bin/$binary" "$PREFIX/bin/$binary"
    fi
done
[ -f "$PKG_DIR/uninstall.sh" ] || die "安装包不完整：缺少 uninstall.sh" "Incomplete package: uninstall.sh is missing"
install -m 0755 "$PKG_DIR/uninstall.sh" "$PREFIX/uninstall.sh"
install -d -m 0755 /usr/local/sbin
ln -sf "$PREFIX/uninstall.sh" /usr/local/sbin/taromesh-uninstall

log "准备配置与数据目录（已有配置不会被覆盖）" \
    "Preparing config/data (existing config is never overwritten)"
install -d -m 0750 "$CONFIG_DIR" "$DATA_DIR"
if [ ! -f "$CONFIG_FILE" ]; then
    install -m 0660 "$PKG_DIR/share/config.ini.example" "$CONFIG_FILE"
    # 静态服务器版默认以 server 模式注册到控制面；个人节点可改成 normal。
    # 配置模板可能是 CRLF 检出；[[:space:]] 同时吃掉 。
    sed -i 's/^mode=normal[[:space:]]*$/mode=server/' "$CONFIG_FILE" 2>/dev/null || true
    info "已创建 $CONFIG_FILE（server 模式）" "Created $CONFIG_FILE (server mode)"
else
    info "保留已有配置 $CONFIG_FILE" "Keeping existing config $CONFIG_FILE"
fi
if [ "$RUN_USER" != "root" ]; then
    chown "$RUN_USER:$RUN_USER" "$CONFIG_DIR" "$CONFIG_FILE" "$DATA_DIR" 2>/dev/null || true
    chmod 0750 "$CONFIG_DIR" 2>/dev/null || true
    chmod 0660 "$CONFIG_FILE" 2>/dev/null || true
fi

if [ -d "$PKG_DIR/certs" ]; then
    install -d -m 0750 "$CONFIG_DIR/certs"
    for cert in "$PKG_DIR"/certs/*; do
        [ -f "$cert" ] || continue
        base=$(basename "$cert")
        if [ ! -f "$CONFIG_DIR/certs/$base" ]; then
            install -m 0644 "$cert" "$CONFIG_DIR/certs/$base"
        fi
    done
    [ "$RUN_USER" != "root" ] && chown -R "$RUN_USER:$RUN_USER" "$CONFIG_DIR/certs" 2>/dev/null || true
fi
# 配置引用了相对 CA 但安装包/目标机都没有时，提前说清楚，避免连不上
# 信令却只能翻日志。
if grep -q '^signal_ca_file=certs/dev-ca.crt' "$CONFIG_FILE" 2>/dev/null &&
    [ ! -f "$CONFIG_DIR/certs/dev-ca.crt" ]; then
    warn "配置引用 certs/dev-ca.crt，但安装包未包含该 CA；请把服务端 CA 放到 $CONFIG_DIR/certs/dev-ca.crt" \
        "config references certs/dev-ca.crt but it is missing; place the CA at $CONFIG_DIR/certs/dev-ca.crt"
fi

[ -e /dev/net/tun ] || warn "未找到 /dev/net/tun：组网需要内核 TUN 支持（modprobe tun）" \
    "/dev/net/tun not found: mesh networking needs kernel TUN support (modprobe tun)"

register_services

cat > "$MANIFEST" <<EOF
[Install]
version=$VERSION
install_dir=$PREFIX
config=$CONFIG_FILE
data_dir=$DATA_DIR
init=$INIT
service_user=$RUN_USER
services=$SERVICES
lang=$LANG_CODE
EOF
chmod 0644 "$MANIFEST"
# 程序目录再放一份：自定义 --data-dir 时卸载器也能找到真实目录。
cp -f "$MANIFEST" "$PREFIX/install.ini" 2>/dev/null || true

log "安装完成" "Installation complete"
info "服务 / services: taromesh-clientd (+ taromesh-clientweb)，管理端口 / web port 7081" \
    "services: taromesh-clientd (+ taromesh-clientweb), web port 7081"
info "配置文件 / config: $CONFIG_FILE" "config: $CONFIG_FILE"
info "卸载 / uninstall: sudo $PREFIX/uninstall.sh（保留配置/数据）" \
    "uninstall: sudo $PREFIX/uninstall.sh (config/data preserved)"
info "完全卸载 / purge: sudo $PREFIX/uninstall.sh --purge" \
    "purge: sudo $PREFIX/uninstall.sh --purge"
