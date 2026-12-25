#!/bin/sh
# TaroMesh Linux 桌面版安装程序 / TaroMesh Linux desktop installer
#
# 桌面版 = client（含 RDP 远程桌面）+ client-gui + 托盘 + 服务安装器。
# 安装前会检测发行版/图形会话/glibc；支持时自动安装 GTK/WebKitGTK/XCB/
# ALSA/FFmpeg 等运行依赖，并注册以桌面登录用户运行的系统服务。
#
# 用法 / Usage:
#   sudo ./install.sh
#   sudo sh taromesh-desktop-<版本>-linux-x86_64.run
#   sudo ./install.sh --user alice --lang=en
#
# 注意：桌面版是 glibc 动态链接包；musl（Alpine/OpenWrt）请用 server static 包。

set -eu

APP_NAME="TaroMesh"
PREFIX="/opt/taromesh"
CONFIG_DIR="/etc/taromesh"
DATA_DIR="/var/lib/taromesh"
SKIP_DEPS=0
FORCE=0
NO_SERVICE=0
SERVICE_USER=""
LANG_CODE="en"

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
PKG_DIR=$SCRIPT_DIR
SOURCE_DIR="$PKG_DIR/bin"
VERSION=$(cat "$PKG_DIR/VERSION" 2>/dev/null || echo "unknown")
PKG_ARCH=$(cat "$PKG_DIR/ARCH" 2>/dev/null || echo "")

detect_lang() {
    value=${TAROMESH_LANG:-${LC_ALL:-${LANG:-}}}
    case "$value" in
        zh|zh_*|zh-*|*_CN*|*_cn*) LANG_CODE="zh" ;;
        *) LANG_CODE="en" ;;
    esac
}

say() {
    if [ "$LANG_CODE" = "zh" ]; then printf '%s' "$1"; else printf '%s' "$2"; fi
}
log()  { printf '\033[1;36m== %s\033[0m\n' "$(say "$1" "$2")"; }
info() { printf '   %s\n' "$(say "$1" "$2")"; }
warn() { printf '\033[1;33m%s: %s\033[0m\n' "$(say '警告' 'Warning')" "$(say "$1" "$2")" >&2; }
die()  { printf '\033[1;31m%s: %s\033[0m\n' "$(say '安装失败' 'Installation failed')" "$(say "$1" "$2")" >&2; exit 1; }

usage() {
    cat <<EOF
$APP_NAME Linux $(say '桌面版安装程序' 'desktop installer')

$(say '用法' 'Usage'): sudo sh $0 [$(say '选项' 'options')]

  --prefix=DIR       $(say '程序安装目录' 'program directory') (default $PREFIX)
  --config-dir=DIR   $(say '配置目录' 'config directory') (default $CONFIG_DIR)
  --data-dir=DIR     $(say '数据目录' 'data directory') (default $DATA_DIR)
  --user=NAME        $(say '桌面登录用户（默认从 sudo 推导）' 'desktop user (defaults to sudo user)')
  --skip-deps        $(say '不自动安装系统依赖' 'skip system dependencies')
  --no-service       $(say '只安装文件/菜单，不注册服务' 'install files only, no service')
  --force            $(say '强制安装（跳过图形会话检查）' 'force install (skip graphical session check)')
  --lang=zh|en       $(say '界面语言' 'UI language')
  -h, --help         $(say '显示帮助' 'show this help')
EOF
}

# --help 不需要 root；其余操作需要 root 来安装服务和系统依赖。
for arg in "$@"; do
    case "$arg" in
        -h|--help) detect_lang; usage; exit 0 ;;
        --lang=*) TAROMESH_LANG=${arg#*=} ;;
    esac
done

if [ "$(id -u)" -ne 0 ]; then
    if command -v sudo >/dev/null 2>&1; then
        printf '需要 root 权限 / root privileges required; re-running with sudo...\n'
        exec sudo -- sh "$0" "$@"
    fi
    printf '安装失败 / Installation failed: 请以 root 运行 / run as root: sudo sh %s\n' "$0" >&2
    exit 1
fi

while [ $# -gt 0 ]; do
    case "$1" in
        --prefix=*)      PREFIX=${1#*=} ;;
        --config-dir=*)  CONFIG_DIR=${1#*=} ;;
        --data-dir=*)    DATA_DIR=${1#*=} ;;
        --user=*)        SERVICE_USER=${1#*=} ;;
        --user)
            shift
            [ $# -gt 0 ] || die "--user 缺少值" "--user missing value"
            SERVICE_USER=$1
            ;;
        --skip-deps)     SKIP_DEPS=1 ;;
        --no-service)    NO_SERVICE=1 ;;
        --force)         FORCE=1 ;;
        --lang=*)        TAROMESH_LANG=${1#*=} ;;
        --lang)
            shift
            [ $# -gt 0 ] || die "--lang 缺少值" "--lang missing value"
            TAROMESH_LANG=$1
            ;;
        -h|--help) detect_lang; usage; exit 0 ;;
        *) die "未知参数 / unknown option: $1" "未知参数 / unknown option: $1" ;;
    esac
    shift
done
detect_lang

case "$PREFIX" in /?*) ;; *) die "--prefix 必须是绝对路径" "--prefix must be absolute" ;; esac
case "$CONFIG_DIR" in /?*) ;; *) die "--config-dir 必须是绝对路径" "--config-dir must be absolute" ;; esac
case "$DATA_DIR" in /?*) ;; *) die "--data-dir 必须是绝对路径" "--data-dir must be absolute" ;; esac

SERVICE_DIR="$PREFIX/service"
CONFIG_FILE="$CONFIG_DIR/config.ini"
MANIFEST="$DATA_DIR/install.ini"
UNINSTALL_SYMLINK="/usr/local/sbin/taromesh-uninstall"

# ---------------------------------------------------------------- 目标用户
resolve_user() {
    if [ -z "$SERVICE_USER" ] && [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != "root" ]; then
        SERVICE_USER=$SUDO_USER
    fi
    if [ -z "$SERVICE_USER" ] && [ -n "${PKEXEC_UID:-}" ]; then
        SERVICE_USER=$(getent passwd "$PKEXEC_UID" 2>/dev/null | cut -d: -f1)
    fi
    if [ -z "$SERVICE_USER" ]; then
        candidate=$(logname 2>/dev/null || true)
        [ -n "$candidate" ] && [ "$candidate" != "root" ] && SERVICE_USER=$candidate
    fi
    if [ -z "$SERVICE_USER" ]; then
        die "无法确定桌面登录用户；请用 sudo 运行，或加 --user <用户名>" \
            "cannot determine the desktop user; run with sudo or pass --user <name>"
    fi
    if [ "$SERVICE_USER" = "root" ]; then
        die "桌面服务不能以 root 运行（无法访问用户图形会话）；请用普通用户 sudo 执行" \
            "the desktop service cannot run as root; run sudo as a desktop user"
    fi
    id "$SERVICE_USER" >/dev/null 2>&1 || die "用户不存在：$SERVICE_USER" "user does not exist: $SERVICE_USER"
}

# 目标用户是否有 X11/Wayland 会话：直接扫 /proc 里的环境变量（root 可读）。
has_graphical_session() {
    user=$1
    uid=$(id -u "$user" 2>/dev/null) || return 1
    for environ in /proc/[0-9]*/environ; do
        [ -r "$environ" ] || continue
        owner=$(stat -c %u "$environ" 2>/dev/null || echo "")
        [ "$owner" = "$uid" ] || continue
        if tr '\0' '\n' < "$environ" 2>/dev/null | grep -qE '^(DISPLAY|WAYLAND_DISPLAY)='; then
            return 0
        fi
    done
    # 不用 /tmp/.X11-unix/X0 这种系统级回退：它可能属于别的登录用户。
    # Wayland socket 位于 /run/user/<uid>，按目标用户区分，是安全的。
    ls /run/user/"$uid"/wayland-* >/dev/null 2>&1 && return 0
    return 1
}

# ---------------------------------------------------------------- 环境检查
check_support() {
    host_arch=$(uname -m)
    case "$host_arch" in
        x86_64|amd64) host_arch="x86_64" ;;
        aarch64|arm64) host_arch="aarch64" ;;
        *) die "桌面版支持 x86_64 与 aarch64（当前 $host_arch）" "desktop installer supports x86_64 and aarch64 (found $host_arch)" ;;
    esac
    if [ -n "$PKG_ARCH" ] && [ "$PKG_ARCH" != "$host_arch" ]; then
        die "安装包架构是 $PKG_ARCH，当前系统是 $host_arch" "package architecture $PKG_ARCH does not match system $host_arch"
    fi
    # 不能只看 musl loader 是否存在（很多 glibc 构建机也装了 musl 工具链）；
    # 以 ldd 自己报告的 libc 为准。
    if ! ldd --version 2>&1 | grep -qiE 'glibc|GNU libc|GNU C Library'; then
        die "检测到非 glibc 系统（Alpine/OpenWrt 等）；桌面版需要 glibc。服务器请使用 static 包。" \
            "non-glibc system detected; the desktop package requires glibc. Use the static server package instead."
    fi
    if [ "$NO_SERVICE" != 1 ]; then
        command -v systemctl >/dev/null 2>&1 || die "桌面版需要 systemd" "desktop installer requires systemd"
    fi
    command -v ldd >/dev/null 2>&1 || die "缺少 ldd（glibc 工具）" "ldd is missing"
    if ! has_graphical_session "$SERVICE_USER"; then
        if [ "$FORCE" = 1 ]; then
            warn "未检测到 $SERVICE_USER 的图形会话；按 --force 继续，远程桌面可能不可用" \
                "no graphical session for $SERVICE_USER; continuing due to --force, remote desktop may not work"
        else
            die "未检测到 $SERVICE_USER 的图形会话。请先登录桌面（X11/Wayland），或用 --force 跳过检查。" \
                "no graphical session for $SERVICE_USER; log into the desktop (X11/Wayland) or use --force."
        fi
    fi
    if [ ! -e /dev/net/tun ]; then
        modprobe tun 2>/dev/null || true
        [ -e /dev/net/tun ] || warn "未找到 /dev/net/tun；组网需要内核 TUN 支持" "/dev/net/tun not found; mesh needs kernel TUN"
    fi
}

# ---------------------------------------------------------------- 依赖安装
PKG_MANAGER=""
detect_pkg_manager() {
    for manager in apt-get dnf yum zypper pacman; do
        if command -v "$manager" >/dev/null 2>&1; then PKG_MANAGER=$manager; return 0; fi
    done
    PKG_MANAGER="none"
}

# apt 的包名在 24.04+ 改成了 t64；用 apt-cache 选存在的那个。
apt_pick() {
    for candidate in "$@"; do
        if apt-cache show "$candidate" >/dev/null 2>&1; then
            printf '%s ' "$candidate"
            return 0
        fi
    done
}

desktop_packages() {
    case "$PKG_MANAGER" in
        apt-get)
            printf '%s ' ca-certificates ffmpeg
            apt_pick libgtk-3-0t64 libgtk-3-0
            apt_pick libasound2t64 libasound2
            printf '%s ' libwebkit2gtk-4.1-0 libayatana-appindicator3-1 librsvg2-2 \
                libstdc++6 libatomic1 libxcb1 libxcb-shm0 libxcb-randr0 libxcb-render0 \
                libxkbcommon0 libx11-6 libx11-xcb1 libxext6 libxfixes3 libxdamage1 \
                libxcomposite1 libxrandr2 libxi6 libxcursor1 libxinerama1 libxtst6 \
                libdbus-1-3 libgl1 libegl1 libgbm1
            ;;
        dnf|yum)
            printf '%s ' ca-certificates ffmpeg gtk3 webkit2gtk4.1 libappindicator-gtk3 \
                librsvg2 alsa-lib libstdc++ libatomic libxcb libX11 libX11-xcb libXext \
                libXfixes libXdamage libXcomposite libXrandr libXi libXcursor libXinerama \
                libXtst libxkbcommon dbus-libs mesa-libGL mesa-libEGL mesa-libgbm
            ;;
        zypper)
            printf '%s ' ca-certificates ffmpeg gtk3 webkit2gtk-4_1 libayatana-appindicator3-1 \
                librsvg-2-2 alsa-lib libstdc++6 libatomic1 libxcb1 libX11-6 libX11-xcb1 \
                libXext6 libXfixes3 libXdamage1 libXcomposite1 libXrandr2 libXi6 \
                libXcursor1 libXinerama1 libXtst6 libxkbcommon0 libdbus-1-3 \
                Mesa-libGL1 Mesa-libEGL1 Mesa-libgbm1
            ;;
        pacman)
            printf '%s ' ca-certificates ffmpeg gtk3 webkit2gtk-4.1 libayatana-appindicator \
                librsvg alsa-lib gcc-libs libxcb libx11 libxext libxfixes libxdamage \
                libxcomposite libxrandr libxi libxcursor libxinerama libxtst libxkbcommon \
                dbus mesa
            ;;
        *)
            ;;
    esac
}

install_dependencies() {
    if [ "$SKIP_DEPS" = 1 ]; then
        info "按 --skip-deps 跳过依赖安装" "Skipping dependencies (--skip-deps)"
        return 0
    fi
    detect_pkg_manager
    if [ "$PKG_MANAGER" = "none" ]; then
        die "未识别的包管理器；桌面版需要 apt/dnf/yum/zypper/pacman" "unsupported package manager; desktop needs apt/dnf/yum/zypper/pacman"
    fi
    info "使用 $PKG_MANAGER 安装桌面运行依赖" "Installing desktop dependencies via $PKG_MANAGER"
    case "$PKG_MANAGER" in
        apt-get)
            export DEBIAN_FRONTEND=noninteractive
            apt-get update -y || warn "apt-get update 失败，继续" "apt-get update failed; continuing"
            # 先 update 再选 t64/非 t64 包名，避免缓存为空时选错。
            packages=$(desktop_packages)
            # shellcheck disable=SC2086
            apt-get install -y --no-install-recommends $packages || warn "部分依赖安装失败，继续检查" "some dependencies failed; continuing"
            ;;
        dnf)
            packages=$(desktop_packages)
            dnf install -y $packages || warn "部分依赖安装失败，继续检查" "some dependencies failed; continuing" ;;
        yum)
            packages=$(desktop_packages)
            yum install -y $packages || warn "部分依赖安装失败，继续检查" "some dependencies failed; continuing" ;;
        zypper)
            packages=$(desktop_packages)
            zypper --non-interactive install -y $packages || warn "部分依赖安装失败，继续检查" "some dependencies failed; continuing" ;;
        pacman)
            packages=$(desktop_packages)
            pacman -Sy --noconfirm --needed $packages || warn "部分依赖安装失败，继续检查" "some dependencies failed; continuing" ;;
    esac
}

# 安装依赖后再次检查二进制可执行所需的库/GLIBC。
check_binary() {
    binary=$1
    output=$(ldd "$binary" 2>&1 || true)
    if echo "$output" | grep -q 'not found'; then
        if echo "$output" | grep -q 'GLIBC_.*not found'; then
            detail=$(echo "$output" | grep 'GLIBC_' | head -n 1)
            die "系统 glibc 版本过旧：$detail。请升级发行版，或改用 server static 包。" \
                "system glibc is too old: $detail. Upgrade the distro or use the static server package."
        fi
        missing=$(echo "$output" | awk '/not found/{print $1}' | sort -u | tr '\n' ' ')
        die "缺少运行库：$missing（已尝试安装依赖，请手动补齐后重试）" \
            "missing shared libraries: $missing (install them and retry)"
    fi
}

# ---------------------------------------------------------------- 旧安装
remove_previous() {
    if [ -x "$PREFIX/uninstall.sh" ]; then
        log "检测到旧安装，先卸载旧程序（配置与数据保留）" \
            "Existing installation found; uninstalling old program (config/data preserved)"
        "$PREFIX/uninstall.sh" --keep-config --from-installer --quiet || \
            warn "旧版本卸载返回非零，继续安装" "old uninstaller returned non-zero; continuing"
    fi
}

# ---------------------------------------------------------------- 主流程
resolve_user
log "$APP_NAME Linux 桌面版安装程序（版本 $VERSION，架构 $(uname -m)）" \
    "$APP_NAME Linux desktop installer (version $VERSION, arch $(uname -m))"
info "桌面用户 / desktop user: $SERVICE_USER" "desktop user: $SERVICE_USER"
info "程序目录 / program dir: $PREFIX" "program dir: $PREFIX"
info "配置目录 / config dir: $CONFIG_DIR" "config dir: $CONFIG_DIR"
info "数据目录 / data dir: $DATA_DIR" "data dir: $DATA_DIR"

[ -f "$SOURCE_DIR/client" ] || die "安装包不完整：缺少 bin/client" "Incomplete package: bin/client missing"
[ -f "$SOURCE_DIR/client-gui" ] || die "安装包不完整：缺少 bin/client-gui" "Incomplete package: bin/client-gui missing"
[ -f "$SOURCE_DIR/service-installer" ] || die "安装包不完整：缺少 bin/service-installer" "Incomplete package: bin/service-installer missing"
[ -f "$SOURCE_DIR/taromesh-updater" ] || die "安装包不完整：缺少 bin/taromesh-updater" "Incomplete package: bin/taromesh-updater missing"

check_support
remove_previous
install_dependencies
check_binary "$SOURCE_DIR/client"
check_binary "$SOURCE_DIR/client-gui"
check_binary "$SOURCE_DIR/taromesh-updater"

log "安装程序文件" "Installing program files"
install -d -m 0755 "$PREFIX" "$PREFIX/bin" "$PREFIX/service"
for binary in client service-installer taromesh-tray taromesh-updater ipc-probe; do
    if [ -f "$SOURCE_DIR/$binary" ]; then
        install -m 0755 "$SOURCE_DIR/$binary" "$PREFIX/bin/$binary"
    fi
done
install -m 0755 "$SOURCE_DIR/client-gui" "$PREFIX/client-gui"
ln -sf "bin/taromesh-updater" "$PREFIX/taromesh-updater"

# GUI 按 `<GUI 目录>/service/<binary>` 查找守护进程与安装器。
ln -sf "../bin/client" "$PREFIX/service/client"
ln -sf "../bin/service-installer" "$PREFIX/service/service-installer"
[ -f "$PREFIX/bin/taromesh-tray" ] && ln -sf "../bin/taromesh-tray" "$PREFIX/service/taromesh-tray"
[ -f "$PKG_DIR/uninstall.sh" ] || die "安装包不完整：缺少 uninstall.sh" "Incomplete package: uninstall.sh missing"
install -m 0755 "$PKG_DIR/uninstall.sh" "$PREFIX/uninstall.sh"
install -d -m 0755 /usr/local/sbin
ln -sf "$PREFIX/uninstall.sh" "$UNINSTALL_SYMLINK"

log "准备配置与数据目录（已有配置不会被覆盖）" "Preparing config/data (existing config is not overwritten)"
install -d -m 0750 "$CONFIG_DIR" "$DATA_DIR"
CONFIG_CREATED=0
if [ ! -f "$CONFIG_FILE" ]; then
    install -m 0660 "$PKG_DIR/share/config.ini.example" "$CONFIG_FILE"
    # 桌面版默认普通节点（示例本身就是 normal）。
    sed -i 's/^mode=server[[:space:]]*$/mode=normal/' "$CONFIG_FILE" 2>/dev/null || true
    CONFIG_CREATED=1
    info "已创建 $CONFIG_FILE" "Created $CONFIG_FILE"
else
    info "保留已有配置 $CONFIG_FILE" "Keeping existing config $CONFIG_FILE"
    if grep -q '^mode=server' "$CONFIG_FILE" 2>/dev/null; then
        warn "现有配置是 server 模式；桌面版通常应改为 mode=normal" \
            "existing config uses mode=server; a desktop install normally wants mode=normal"
    fi
fi
chown "$SERVICE_USER:$SERVICE_USER" "$CONFIG_DIR" "$CONFIG_FILE" "$DATA_DIR" 2>/dev/null || true
chmod 0750 "$CONFIG_DIR" 2>/dev/null || true
chmod 0660 "$CONFIG_FILE" 2>/dev/null || true

if [ -d "$PKG_DIR/certs" ]; then
    install -d -m 0750 "$CONFIG_DIR/certs"
    for cert in "$PKG_DIR"/certs/*; do
        [ -f "$cert" ] || continue
        base=$(basename "$cert")
        [ -f "$CONFIG_DIR/certs/$base" ] || install -m 0644 "$cert" "$CONFIG_DIR/certs/$base"
    done
    chown -R "$SERVICE_USER:$SERVICE_USER" "$CONFIG_DIR/certs" 2>/dev/null || true
fi
if grep -q '^signal_ca_file=certs/dev-ca.crt' "$CONFIG_FILE" 2>/dev/null &&
    [ ! -f "$CONFIG_DIR/certs/dev-ca.crt" ]; then
    warn "配置引用 certs/dev-ca.crt，但安装包未包含该 CA" "config references certs/dev-ca.crt but the package has no CA"
fi

log "安装桌面菜单与图标" "Installing desktop entry and icon"
install -d -m 0755 /usr/share/applications /usr/share/icons/hicolor/256x256/apps
# Exec 用实际安装前缀生成（支持 --prefix 自定义）。
cat > /usr/share/applications/taromesh.desktop <<EOF
[Desktop Entry]
Type=Application
Name=$APP_NAME
Comment=$APP_NAME mesh networking and remote desktop
Exec="$PREFIX/client-gui"
Icon=taromesh
Terminal=false
Categories=Network;RemoteAccess;
StartupWMClass=TaroMesh
EOF
chmod 0644 /usr/share/applications/taromesh.desktop
if [ -f "$PKG_DIR/share/taromesh.png" ]; then
    install -m 0644 "$PKG_DIR/share/taromesh.png" /usr/share/icons/hicolor/256x256/apps/taromesh.png
fi
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database /usr/share/applications >/dev/null 2>&1 || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t /usr/share/icons/hicolor >/dev/null 2>&1 || true

if [ "$NO_SERVICE" = 1 ]; then
    info "按 --no-service 跳过服务注册" "Skipping service registration (--no-service)"
else
    log "注册桌面服务（用户：$SERVICE_USER）" "Registering desktop service (user: $SERVICE_USER)"
    # 先清掉同一配置路径可能残留的服务（旧版本/绿色包），再按新布局注册。
    "$PREFIX/service/service-installer" uninstall "$PREFIX/service" --config "$CONFIG_FILE" >/dev/null 2>&1 || true
    if ! "$PREFIX/service/service-installer" install "$PREFIX/service" \
        --config "$CONFIG_FILE" --data-dir "$DATA_DIR" --user "$SERVICE_USER"; then
        die "服务注册失败；请确认 systemd 可用，并查看 /var/lib/taromesh/service-install.log" \
            "service registration failed; check systemd and /var/lib/taromesh/service-install.log"
    fi
    sleep 2
    unit=$(systemctl list-units --type=service --all --no-legend --plain 'taromesh-daemon-*.service' 2>/dev/null | awk '{print $1}' | head -n 1)
    if [ -n "$unit" ] && ! systemctl is-active "$unit" >/dev/null 2>&1; then
        warn "服务 $unit 未处于 active；请查看 journalctl -u $unit" "service $unit is not active; check journalctl -u $unit"
    fi
fi

cat > "$MANIFEST" <<EOF
[Install]
version=$VERSION
install_dir=$PREFIX
config=$CONFIG_FILE
data_dir=$DATA_DIR
service_user=$SERVICE_USER
init=systemd
desktop=1
EOF
chmod 0644 "$MANIFEST"
cp -f "$MANIFEST" "$PREFIX/install.ini" 2>/dev/null || true

log "安装完成" "Installation complete"
info "从应用菜单启动 TaroMesh，或运行：$PREFIX/client-gui" \
    "Launch TaroMesh from the applications menu, or run: $PREFIX/client-gui"
if [ "$NO_SERVICE" = 1 ]; then
    info "服务：未注册（--no-service）" "service: not registered (--no-service)"
else
    info "服务 / service: taromesh-daemon（以 $SERVICE_USER 运行，RDP/组网已启用）" \
        "service: taromesh-daemon (runs as $SERVICE_USER; RDP/mesh enabled)"
fi
info "配置文件 / config: $CONFIG_FILE" "config: $CONFIG_FILE"
info "卸载 / uninstall: sudo $PREFIX/uninstall.sh（保留配置/数据）" \
    "uninstall: sudo $PREFIX/uninstall.sh (config/data preserved)"
info "完全卸载 / purge: sudo $PREFIX/uninstall.sh --purge" \
    "purge: sudo $PREFIX/uninstall.sh --purge"
