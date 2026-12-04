#!/usr/bin/env bash
# Install the native packages required by TaroMesh's Linux RDP host.
#
#   sudo bash scripts/linux-rdp-deps.sh
#
# The script is intentionally only for Debian/Ubuntu. Build tools are not
# installed here; `rustup`/Cargo must already be available for the user that
# runs `scripts/rdp-linux-test.sh`.

set -euo pipefail

if [[ "$(id -u)" -ne 0 ]]; then
    echo "请用 root 运行: sudo bash scripts/linux-rdp-deps.sh" >&2
    exit 1
fi

if ! command -v apt-get >/dev/null 2>&1; then
    echo "当前脚本只支持 Debian/Ubuntu (apt-get)" >&2
    exit 1
fi

export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y --no-install-recommends \
    build-essential \
    pkg-config \
    ffmpeg \
    xvfb \
    x11-utils \
    xdotool \
    libasound2-dev \
    libx11-dev \
    libxcb1-dev \
    libxcb-shm0-dev \
    libxcb-randr0-dev \
    libxcb-shape0-dev \
    libxcb-xfixes0-dev \
    libxkbcommon-dev \
    libxtst-dev \
    gstreamer1.0-tools \
    gstreamer1.0-plugins-base \
    gstreamer1.0-plugins-good \
    gstreamer1.0-pipewire

# Wayland capture uses Mutter's private ScreenCast/RemoteDesktop D-Bus APIs
# and a gst-launch pipewiresrc pipeline. X11 fallback still uses scrap/enigo.
echo "Linux RDP host dependencies installed."
