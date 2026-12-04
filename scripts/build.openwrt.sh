#!/usr/bin/env bash
# TaroMesh OpenWrt 构建（在 Linux 构建机上执行）。
#
#   TAROMESH_OPENWRT_TARGET=aarch64|mips  ./scripts/build.openwrt.sh [package|firmware|all]
#
# 两种目标：
#   aarch64（默认）：厂商 immortalwrt 树（hc_cpe），源码已由 build.openwrt.ps1
#                    同步到 <tree>/package/taromesh/src。
#   mips          ：OpenWrt 23.05 SDK（ramips/mt7620），由 openwrt/mips/prepare-src.sh
#                    组装源码（含 ring→scytale-ring 等补丁）。
#
# package 模式会为每个架构各构建两种安装形态（TAROMESH_PACKAGE_VARIANTS 可覆盖）：
#   compressed —— 二进制 gzip -9 放 /usr/lib/taromesh/taromesh.gz
#                 （小 flash 设备，init 启动时解压到 tmpfs）
#   plain      —— 二进制直接放 /usr/bin/taromesh
#                 （大 flash / extroot 设备）
# 产出的 ipk 统一放到 TAROMESH_IPK_OUT（默认 ~/openwrt/taromesh-ipk-out/<target>），
# 文件名带 _compressed / _plain 后缀，由 build.openwrt.ps1 回传并同步到 dist。
#
# 相关环境变量：
#   TAROMESH_REPO_DIR      仓库镜像目录（默认 ~/openwrt/taromesh-repo），ps1 同步到这里
#   OPENWRT_TREE          厂商 immortalwrt 树
#   OPENWRT_SDK           MIPS 的 SDK 目录（默认 ~/openwrt/sdk-ramips）
#   TAROMESH_IPK_OUT       ipk 汇总目录
set -euo pipefail

TARGET="${TAROMESH_OPENWRT_TARGET:-aarch64}"
WHAT="${1:-all}"
REPO="${TAROMESH_REPO_DIR:-$HOME/openwrt/taromesh-repo}"
IPK_OUT="${TAROMESH_IPK_OUT:-$HOME/openwrt/taromesh-ipk-out/$TARGET}"
VARIANTS="${TAROMESH_PACKAGE_VARIANTS:-compressed plain}"

# 版本号单一真源：同步 OpenWrt Makefile 的 PKG_VERSION（幂等；node 缺失时告警）。
if command -v node >/dev/null 2>&1 && [ -f "$REPO/scripts/sync-version.mjs" ]; then
  node "$REPO/scripts/sync-version.mjs"
else
  echo "警告: 未找到 node，跳过版本号同步（OpenWrt PKG_VERSION 可能漂移）" >&2
fi

JOBS="${JOBS:-$(nproc)}"
export PATH="$HOME/.cargo/bin:$PATH"

# 兼容改名前的构建机：本地包目录曾叫 package/reburn。
migrate_pkg_dir() { # $1 = buildroot root
  local root="$1"
  if [ ! -d "$root/package/taromesh" ] && [ -d "$root/package/reburn" ]; then
    echo "[migrate] $root/package/reburn -> package/taromesh"
    mv "$root/package/reburn" "$root/package/taromesh"
  fi
  if [ -f "$root/.config" ]; then
    sed -i 's/CONFIG_PACKAGE_reburn/CONFIG_PACKAGE_taromesh/g' "$root/.config"
  fi
  find "$root/bin/packages" -name 'reburn_*.ipk' -delete 2>/dev/null || true
}

# 依次构建每个安装形态，并把成功的 ipk 汇总到 $IPK_OUT。
build_variants() { # $1 = buildroot root
  local root="$1" variant ipk base
  mkdir -p "$IPK_OUT"
  find "$IPK_OUT" -name '*.ipk' -delete 2>/dev/null || true
  cd "$root"
  [ -f .config ] || make defconfig >/dev/null 2>&1
  for variant in $VARIANTS; do
    echo ""
    echo "== [$(basename "$root")] 构建 ipk 变体：$variant =="
    # buildroot 的 `.built` 戳记会让 compile 在源码已更新时直接跳过，
    # 必须先 clean；cargo 依赖缓存在外部 CARGO_TARGET_DIR，clean 不疼。
    find bin/packages -name 'taromesh_*.ipk' -delete 2>/dev/null || true
    make -j"$JOBS" package/taromesh/clean >/dev/null 2>&1 || true
    make -j"$JOBS" package/taromesh/compile V=s TAROMESH_PACKAGE_VARIANT="$variant"
    ipk="$(find bin/packages -name 'taromesh_*.ipk' | head -1)"
    if [ -z "$ipk" ]; then
      echo "错误：变体 $variant 未生成 taromesh ipk" >&2
      exit 1
    fi
    base="$(basename "$ipk" .ipk)"
    cp -f "$ipk" "$IPK_OUT/${base}_${variant}.ipk"
    echo "  -> $IPK_OUT/${base}_${variant}.ipk"
  done
  echo ""
  echo "=== ipk 产物（$IPK_OUT）==="
  ls -lh "$IPK_OUT"/*.ipk
}

if [ "$TARGET" = "mips" ]; then
  SDK="${OPENWRT_SDK:-$HOME/openwrt/sdk-ramips}"
  PKG="$SDK/package/taromesh"
  [ -d "$SDK" ] || { echo "找不到 SDK：$SDK（请先解压 openwrt-sdk-23.05.6-ramips-mt7620）" >&2; exit 1; }
  [ -d "$REPO" ] || { echo "找不到仓库镜像：$REPO" >&2; exit 1; }

  echo "== [mips] 组装源码 =="
  migrate_pkg_dir "$SDK"
  bash "$REPO/openwrt/mips/prepare-src.sh" "$REPO" "$PKG/src"

  echo "== [mips] 安装包定义 =="
  mkdir -p "$PKG"
  cp "$REPO/openwrt/package/taromesh/Makefile.mips" "$PKG/Makefile"
  rm -rf "$PKG/files"
  cp -r "$REPO/openwrt/package/taromesh/files" "$PKG/files"

  echo "== [mips] 构建 ipk（$VARIANTS）=="
  build_variants "$SDK"
  exit 0
fi

# —— aarch64：厂商 immortalwrt 树 ——
TREE="${OPENWRT_TREE:-$HOME/openwrt/immortalwrt/immortalwrt-mt798x-cpe}"
[ -d "$TREE" ] || { echo "找不到 OpenWrt 树：$TREE" >&2; exit 1; }
migrate_pkg_dir "$TREE"

echo "== [aarch64] 目标树：$TREE（jobs=$JOBS）=="
case "$WHAT" in
  package)
    build_variants "$TREE"
    ;;
  firmware|all)
    # 固件内置 plain 变体（大 flash NAND），ipk 仍两种都产。
    VARIANTS="plain"
    build_variants "$TREE"
    cd "$TREE"
    make -j"$JOBS" V=s
    echo "=== 固件产物 ==="
    find bin/targets/mediatek/mt7981 -maxdepth 2 -type f \( -name '*hc_cpe*' -o -name 'taromesh*.ipk' \) 2>/dev/null | sort
    ;;
  *) echo "用法：$0 [package|firmware|all]" >&2; exit 2 ;;
esac
