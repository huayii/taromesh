#!/usr/bin/env bash
# 生成 iOS 工程需要的运行时资源：
#   ios/TaroMeshIOS/Resources/config.ini   —— 由 client-gui/config.default.ini
#                                           改写 signal 地址（默认开发信令）
#   ios/TaroMeshIOS/Resources/certs/dev-ca.crt —— 开发 CA（仓库根 certs/）
#
# 两个产物都是生成物（.gitignore），Xcode 的 pre-build 阶段与
# scripts/build.ios.sh 都会先调用本脚本。
#
# 环境变量：
#   TAROMESH_SIGNAL_URL   默认 wss://signal.example.com:8081/ws
#   TAROMESH_CA_FILE      默认为 <repo>/certs/dev-ca.crt
set -euo pipefail

SRC="$(cd "$(dirname "$0")/.." && pwd)"
SIGNAL_URL="${TAROMESH_SIGNAL_URL:-wss://signal.example.com:8081/ws}"
CA_FILE="${TAROMESH_CA_FILE:-$SRC/certs/dev-ca.crt}"
OUT="$SRC/ios/TaroMeshIOS/Resources"

mkdir -p "$OUT/certs"

if [ ! -f "$CA_FILE" ]; then
  echo "prepare-ios-resources: 缺少开发 CA：$CA_FILE" >&2
  echo "  先生成：pwsh -File scripts/gen-dev-certs.ps1（或复制已有的 certs/dev-ca.crt）" >&2
  exit 1
fi
cp "$CA_FILE" "$OUT/certs/dev-ca.crt"

# 只替换信令地址；其余（[Wireguard] backend/mtu、CA 路径）由 App 首次启动
# 时在 ConfigBootstrap 里按 iOS 形态改写。
python3 - "$SRC/client-gui/config.default.ini" "$OUT/config.ini" "$SIGNAL_URL" <<'PY'
import re
import sys

src, dst, signal = sys.argv[1:4]
text = open(src, encoding="utf-8").read()
text = re.sub(r"(?m)^signal=.*$", f"signal={signal}", text)
open(dst, "w", encoding="utf-8").write(text)
PY

echo "prepare-ios-resources: $OUT/config.ini"
echo "prepare-ios-resources: $OUT/certs/dev-ca.crt"
