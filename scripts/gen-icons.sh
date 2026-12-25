#!/usr/bin/env bash
# 从 assets/branding/ 下的四份 SVG 母版生成全部平台图标（Linux / macOS 构建机）。
# 与 scripts/gen-icons.ps1 等价；生成逻辑全部在 scripts/gen-icons.py。
#
#   bash scripts/gen-icons.sh            # 生成
#   bash scripts/gen-icons.sh --check    # 只校验
set -euo pipefail

SRC="$(cd "$(dirname "$0")/.." && pwd)"
cd "$SRC"

CHECK=0
for arg in "$@"; do
  case "$arg" in
    --check) CHECK=1 ;;
    -h|--help) sed -n "2,7p" "$0"; exit 0 ;;
    *) echo "未知参数：$arg" >&2; exit 2 ;;
  esac
done

PYTHON="${TAROMESH_PYTHON:-}"
if [ -z "$PYTHON" ]; then
  for candidate in python3 python; do
    if command -v "$candidate" >/dev/null 2>&1 && "$candidate" -c "import PIL" >/dev/null 2>&1; then
      PYTHON="$candidate"
      break
    fi
  done
fi
[ -n "$PYTHON" ] || { echo "缺少带 Pillow 的 Python 3：pip install pillow" >&2; exit 1; }

if [ "$CHECK" -eq 1 ]; then
  [ -f dist/icons/manifest.json ] || { echo "缺少清单：dist/icons/manifest.json（先运行 bash scripts/gen-icons.sh）" >&2; exit 1; }
  "$PYTHON" scripts/gen-icons.py verify --manifest dist/icons/manifest.json
else
  "$PYTHON" scripts/gen-icons.py all
fi
