#!/bin/sh
# TaroMesh Web Server 安装程序 / TaroMesh Web Server Installer
# 仅支持 systemd 的 x86_64 / aarch64 Linux。二进制为 musl 全静态链接。
set -eu

APP_NAME="TaroMesh Web Server"
SERVICE_NAME="taromesh-web-server"
SERVICE_USER="taromesh"
PREFIX="/opt/taromesh-web-server"
CONFIG_DIR="/etc/taromesh-web-server"
DATA_DIR="/var/lib/taromesh-web-server"
SKIP_DEPS=0
NO_SERVICE=0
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
say() { if [ "$LANG_CODE" = "zh" ]; then printf '%s' "$1"; else printf '%s' "$2"; fi; }
log()  { printf '\033[1;36m== %s\033[0m\n' "$(say "$1" "$2")"; }
info() { printf '   %s\n' "$(say "$1" "$2")"; }
warn() { printf '\033[1;33m%s: %s\033[0m\n' "$(say '警告' 'Warning')" "$(say "$1" "$2")" >&2; }
die()  { printf '\033[1;31m%s: %s\033[0m\n' "$(say '安装失败' 'Installation failed')" "$(say "$1" "$2")" >&2; exit 1; }

usage() {
    cat <<EOF
$APP_NAME $(say '安装程序' 'installer') ($VERSION)
$(say '用法' 'Usage'): sudo sh $0 [$(say '选项' 'options')]
  --prefix=DIR       $(say '程序目录' 'program dir') (default $PREFIX)
  --config-dir=DIR   $(say '配置目录' 'config dir') (default $CONFIG_DIR)
  --data-dir=DIR     $(say '数据目录' 'data dir') (default $DATA_DIR)
  --skip-deps        $(say '不安装系统依赖' 'skip system dependencies')
  --no-service       $(say '只安装文件，不注册 systemd' 'install files only, no systemd')
  --lang=zh|en       $(say '界面语言' 'UI language')
  -h, --help         $(say '显示帮助' 'show this help')
EOF
}

for arg in "$@"; do
    case "$arg" in -h|--help) detect_lang; usage; exit 0 ;; --lang=*) TAROMESH_LANG=${arg#*=} ;; esac
done
if [ "$(id -u)" -ne 0 ]; then
    if command -v sudo >/dev/null 2>&1; then exec sudo -- sh "$0" "$@"; fi
    die "请以 root 运行" "run as root"
fi
while [ $# -gt 0 ]; do
    case "$1" in
        --prefix=*) PREFIX=${1#*=} ;;
        --config-dir=*) CONFIG_DIR=${1#*=} ;;
        --data-dir=*) DATA_DIR=${1#*=} ;;
        --skip-deps) SKIP_DEPS=1 ;;
        --no-service) NO_SERVICE=1 ;;
        --lang=*) TAROMESH_LANG=${1#*=} ;;
        --lang) shift; [ $# -gt 0 ] || die "--lang 缺少值" "--lang missing value"; TAROMESH_LANG=$1 ;;
        *) detect_lang; die "未知参数：$1" "unknown option: $1" ;;
    esac
    shift
done
detect_lang
for path in "$PREFIX" "$CONFIG_DIR" "$DATA_DIR"; do
    case "$path" in /?*) ;; *) die "目录必须是绝对路径：$path" "path must be absolute: $path" ;; esac
done

ARCH=$(uname -m)
case "$ARCH" in x86_64|amd64) ARCH=x86_64 ;; aarch64|arm64) ARCH=aarch64 ;; esac
if [ -n "$PKG_ARCH" ] && [ "$PKG_ARCH" != "$ARCH" ]; then
    die "安装包架构是 $PKG_ARCH，当前系统是 $ARCH" "package arch $PKG_ARCH does not match system $ARCH"
fi
[ -x "$SOURCE_DIR/web-server" ] || die "安装包不完整：缺少 bin/web-server" "incomplete package: bin/web-server missing"
[ -f "$PKG_DIR/share/config.ini.example" ] || die "安装包不完整：缺少配置模板" "incomplete package: config template missing"
[ -f "$PKG_DIR/uninstall.sh" ] || die "安装包不完整：缺少 uninstall.sh" "incomplete package: uninstall.sh missing"

if [ "$NO_SERVICE" != 1 ]; then
    command -v systemctl >/dev/null 2>&1 || die "需要 systemd；其他系统请用 --no-service 或绿色 zip" "systemd required; use --no-service or the portable zip"
fi
if [ "$SKIP_DEPS" != 1 ]; then
    if command -v apt-get >/dev/null 2>&1; then
        DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates >/dev/null 2>&1 || warn "ca-certificates 安装失败" "ca-certificates install failed"
    elif command -v dnf >/dev/null 2>&1; then
        dnf install -y ca-certificates >/dev/null 2>&1 || warn "ca-certificates 安装失败" "ca-certificates install failed"
    fi
fi

if id "$SERVICE_USER" >/dev/null 2>&1; then :; else
    if command -v useradd >/dev/null 2>&1; then
        useradd --system --home-dir "$DATA_DIR" --shell /usr/sbin/nologin "$SERVICE_USER" 2>/dev/null || useradd -r -d "$DATA_DIR" -s /sbin/nologin "$SERVICE_USER" 2>/dev/null || true
    elif command -v adduser >/dev/null 2>&1; then
        adduser -S -D -H -h "$DATA_DIR" -s /sbin/nologin "$SERVICE_USER" 2>/dev/null || true
    fi
fi
RUN_USER="$SERVICE_USER"
if ! id "$RUN_USER" >/dev/null 2>&1; then RUN_USER=root; warn "无法创建系统用户，改为 root 运行" "cannot create service user; running as root"; fi

MANIFEST="$DATA_DIR/install.ini"
CONFIG_FILE="$CONFIG_DIR/config.ini"
O="$PREFIX/uninstall.sh"
if [ -f "$MANIFEST" ]; then
    old_prefix=$(sed -n 's/^install_dir=//p' "$MANIFEST" | head -n 1)
    [ -n "${old_prefix:-}" ] && PREFIX=$old_prefix && O="$PREFIX/uninstall.sh"
fi
if [ -x "$O" ]; then
    info "检测到旧版，先卸载旧程序（保留配置与数据）" "Existing install found; uninstalling old program (config/data kept)"
    "$O" --keep-config --from-installer --quiet || warn "旧卸载器返回非零，继续安装" "old uninstaller returned non-zero; continuing"
fi
if [ "$NO_SERVICE" != 1 ]; then
    systemctl stop "$SERVICE_NAME" 2>/dev/null || true
    systemctl disable "$SERVICE_NAME" 2>/dev/null || true
fi

log "安装程序文件到 $PREFIX" "Installing program files to $PREFIX"
install -d -m 0755 "$PREFIX" "$PREFIX/bin"
install -m 0755 "$SOURCE_DIR/web-server" "$PREFIX/bin/web-server"
install -m 0755 "$PKG_DIR/uninstall.sh" "$PREFIX/uninstall.sh"
install -d -m 0755 /usr/local/sbin
ln -sf "$PREFIX/uninstall.sh" /usr/local/sbin/taromesh-web-server-uninstall
install -d -m 0755 "$CONFIG_DIR"
install -d -m 0750 "$DATA_DIR" "$DATA_DIR/artifacts" "$DATA_DIR/artifacts/update"
if [ ! -f "$CONFIG_FILE" ]; then
    install -m 0640 "$PKG_DIR/share/config.ini.example" "$CONFIG_FILE"
    info "已创建 $CONFIG_FILE" "Created $CONFIG_FILE"
else
    info "保留已有配置 $CONFIG_FILE" "Keeping existing $CONFIG_FILE"
fi
if [ -d "$PKG_DIR/certs" ]; then
    install -d -m 0750 "$DATA_DIR/certs"
    for cert in "$PKG_DIR"/certs/*; do [ -f "$cert" ] || continue; base=$(basename "$cert"); [ -f "$DATA_DIR/certs/$base" ] || install -m 0644 "$cert" "$DATA_DIR/certs/$base"; done
fi
if [ "$RUN_USER" = root ]; then chown root:root "$CONFIG_FILE"; chmod 0600 "$CONFIG_FILE"; else chown "root:$RUN_USER" "$CONFIG_FILE" 2>/dev/null || true; fi
chown -R "$RUN_USER:$RUN_USER" "$DATA_DIR" 2>/dev/null || true

if [ "$NO_SERVICE" = 1 ]; then
    info "跳过 systemd 注册（--no-service）" "Skipping systemd registration (--no-service)"
else
    log "注册并启动 systemd 服务 $SERVICE_NAME" "Registering and starting $SERVICE_NAME"
    unit="/etc/systemd/system/$SERVICE_NAME.service"
    cat > "$unit" <<EOF
[Unit]
Description=TaroMesh Web Server (control plane)
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=$RUN_USER
Group=$RUN_USER
Environment=HOME=$DATA_DIR
WorkingDirectory=$DATA_DIR
ExecStart=$PREFIX/bin/web-server --config $CONFIG_FILE
Restart=on-failure
RestartSec=3

[Install]
WantedBy=multi-user.target
EOF
    chmod 0644 "$unit"
    systemctl daemon-reload
    systemctl enable --now "$SERVICE_NAME" || warn "服务启动失败，请查看 journalctl -u $SERVICE_NAME" "service failed to start; see journalctl -u $SERVICE_NAME"
fi

cat > "$MANIFEST" <<EOF
[Install]
version=$VERSION
install_dir=$PREFIX
config=$CONFIG_FILE
data_dir=$DATA_DIR
service_user=$RUN_USER
init=systemd
kind=web-server
EOF
chmod 0644 "$MANIFEST"
cp -f "$MANIFEST" "$PREFIX/install.ini" 2>/dev/null || true

log "安装完成" "Installation complete"
info "配置：$CONFIG_FILE；数据：$DATA_DIR" "config: $CONFIG_FILE; data: $DATA_DIR"
if [ "$RUN_USER" = root ]; then
    info "查看首次启动随机管理员口令：journalctl -u $SERVICE_NAME -n 80 --no-pager" "Read the first-start admin password: journalctl -u $SERVICE_NAME -n 80 --no-pager"
else
    info "查看首次启动随机管理员口令：sudo journalctl -u $SERVICE_NAME -n 80 --no-pager" "Read the first-start admin password: sudo journalctl -u $SERVICE_NAME -n 80 --no-pager"
fi
info "默认地址：http://<服务器IP>:7080（生产请配置 TLS 或反向代理）" "default URL: http://<server-ip>:7080 (configure TLS or a reverse proxy in production)"
info "卸载：sudo $PREFIX/uninstall.sh（保留配置/数据；--purge 全删）" "uninstall: sudo $PREFIX/uninstall.sh (keeps config/data; --purge removes all)"
