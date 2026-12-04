#!/usr/bin/env bash
# 生成 Android App 需要的运行时资源（都是生成物，已 gitignore）：
#   android/app/src/main/assets/config.ini   —— 由 client-gui/config.default.ini
#                                               改写信令地址与移动端形态
#   android/app/src/main/assets/certs/dev-ca.crt —— 开发 CA（仓库根 certs/）
#
# 首次启动时 App 还会把 CA 改成私有目录的绝对路径（见 AppFiles.bootstrap）。
#
# 环境变量：
#   TAROMESH_SIGNAL_URL   默认 wss://signal.example.com:8081/ws
#   TAROMESH_CA_FILE      默认为 <repo>/certs/dev-ca.crt
set -euo pipefail

SRC="$(cd "$(dirname "$0")/.." && pwd)"
SIGNAL_URL="${TAROMESH_SIGNAL_URL:-wss://signal.example.com:8081/ws}"
CA_FILE="${TAROMESH_CA_FILE:-$SRC/certs/dev-ca.crt}"
OUT="$SRC/android/app/src/main/assets"

mkdir -p "$OUT/certs"

if [ ! -f "$CA_FILE" ]; then
  echo "prepare-android-resources: 缺少开发 CA：$CA_FILE" >&2
  echo "  先生成：pwsh -File scripts/gen-dev-certs.ps1（或复制已有的 certs/dev-ca.crt）" >&2
  exit 1
fi
cp "$CA_FILE" "$OUT/certs/dev-ca.crt"

python3 - "$SRC/client-gui/config.default.ini" "$OUT/config.ini" "$SIGNAL_URL" <<'PY'
import re
import sys

src, dst, signal = sys.argv[1:4]
text = open(src, encoding="utf-8").read()

# 信令地址与 CA 路径（App 首次启动会再改成私有目录绝对路径）。
text = re.sub(r"(?m)^signal=.*$", f"signal={signal}", text)
text = re.sub(r"(?m)^signal_ca_file=.*$", "signal_ca_file=certs/dev-ca.crt", text)

# 移动端形态：TUN 由 VpnService 传入（fd 后端），MTU 1280。
# 注意：**不要**强制 `[Rdp] enabled=0`。该开关是"本机被控端"开关，
# Android 端已通过 cfg 编译掉被控端；而 App 的"远程桌面"tab 用它决定是否
# 显示，写成 0 会让**控制别的设备**的入口整块消失（历史 bug）。
section = ""
lines = []
for raw in text.splitlines():
    trimmed = raw.strip()
    if trimmed.startswith("["):
        section = trimmed.lower()
    if section == "[wireguard]" and trimmed.startswith("backend="):
        lines.append("backend=fd")
        continue
    if section == "[wireguard]" and trimmed.startswith("mtu="):
        lines.append("mtu=1280")
        continue
    lines.append(raw)

open(dst, "w", encoding="utf-8").write("\n".join(lines) + "\n")
PY

echo "prepare-android-resources: $OUT/config.ini"
echo "prepare-android-resources: $OUT/certs/dev-ca.crt"
