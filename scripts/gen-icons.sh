#!/usr/bin/env bash
# 从 assets/branding/taromesh-icon.svg 生成全部平台图标（Linux / macOS 构建机）。
#
# 与 scripts/gen-icons.ps1 等价；生成逻辑都在 scripts/gen-icons.py 里，这里只
# 负责栅格化母版、调用生成器、写清单并校验。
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
    -h|--help) sed -n "2,8p" "$0"; exit 0 ;;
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

SVG="$SRC/assets/branding/taromesh-icon.svg"
SVG_SMALL="$SRC/assets/branding/taromesh-icon-small.svg"
PREVIEW="$SRC/dist/icons"
MANIFEST="$PREVIEW/manifest.json"

if [ "$CHECK" -eq 0 ]; then
  RASTER="$(mktemp -d "${TMPDIR:-/tmp}/taromesh-icons.XXXXXX")"
  trap 'rm -rf "$RASTER"' EXIT

  if [ ! -d "$SRC/client-gui/node_modules/@tauri-apps/cli" ]; then
    echo "== 安装 client-gui 依赖（tauri CLI）"
    pnpm --dir client-gui install --frozen-lockfile
  fi
  echo "== 栅格化矢量母版"
  (
    cd client-gui
    pnpm exec tauri icon "$SVG" -o "$RASTER/main" -p 2048 >/dev/null
    if [ -f "$SVG_SMALL" ]; then
      pnpm exec tauri icon "$SVG_SMALL" -o "$RASTER/small" -p 1024 >/dev/null
    fi
  )

  echo "== 生成各平台图标"
  ARGS=(
    all
    --master "$RASTER/main/2048x2048.png"
    --svg "$SVG"
    --tauri-icons "$SRC/client-gui/src-tauri/icons"
    --android-res "$SRC/android/app/src/main/res"
    --ios-appicon "$SRC/ios/TaroMeshIOS/Assets.xcassets/AppIcon.appiconset"
    --ios-preview "$PREVIEW/ios"
    --web-public "$SRC/client-gui/public"
    --web-public "$SRC/web/app/public"
    --openwrt "$SRC/openwrt/package/taromesh/files"
    --tray-assets "$SRC/crates/client/assets"
    --brand-logo "$SRC/crates/client/assets"
    --preview "$PREVIEW"
  )
  if [ -f "$RASTER/small/1024x1024.png" ]; then
    ARGS+=(--small "$RASTER/small/1024x1024.png")
  fi
  "$PYTHON" scripts/gen-icons.py "${ARGS[@]}"

  echo "== 记录清单"
  FILES=()
  while IFS= read -r line; do FILES+=("$line"); done < <(
    find client-gui/src-tauri/icons android/app/src/main/res \
         ios/TaroMeshIOS/Assets.xcassets/AppIcon.appiconset \
         openwrt/package/taromesh/files crates/client/assets client-gui/public web/app/public \
         "$PREVIEW" -type f \( -name "*.png" -o -name "*.ico" -o -name "*.icns" \) | sort
  )
  "$PYTHON" scripts/gen-icons.py record --out "$MANIFEST" "${FILES[@]}"
fi

echo "== 校验"
[ -f "$MANIFEST" ] || { echo "缺少清单：$MANIFEST（先不带 --check 运行一次）" >&2; exit 1; }
"$PYTHON" scripts/gen-icons.py verify --manifest "$MANIFEST"
echo "图标生成完成：$PREVIEW"