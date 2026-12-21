#!/usr/bin/env bash
# 组装 MIPS（mipsel_24kc）源码树，并打上「ring 不支持 MIPS」所需的补丁。
#
# 用法：prepare-src.sh <repo_root> <dest_src>
#   <repo_root>  仓库根目录（含 crates/、vendor/、client-gui/ui-dist）
#   <dest_src>   目标源码目录（通常是 <sdk>/package/taromesh/src）
#
# 做的事：
#   1. 复制仓库源码子集到 <dest_src>。
#   2. 从 crates.io 拉取并打补丁：
#        - scytale-ring 0.10.1 → 改名为 ring 0.17.14（ring 0.17 无 MIPS asm 的平替）
#        - scytale 0.10.3      → features.rs 的 AtomicU64 改 portable-atomic
#        - gotatun 0.9.2       → 两处 AtomicU64 改 portable-atomic
#      （[patch] 按真实包名匹配，所以必须真的叫 ring，不能只改直接依赖。）
#   3. 把 ring/scytale/gotatun 接进 [patch.crates-io]。
#
# 项目自身的 AtomicU64 → portable-atomic 已在主仓完成（32 位目标无 64 位原子）。
set -euo pipefail

REPO="${1:?usage: prepare-src.sh <repo_root> <dest_src>}"
DEST="${2:?usage: prepare-src.sh <repo_root> <dest_src>}"
CRATES_URLS="${TAROMESH_CRATES_URL:-https://mirrors.ustc.edu.cn/crates.io/crates
https://mirrors.tuna.tsinghua.edu.cn/crates.io/crates
https://mirrors.aliyun.com/crates.io/crates
https://static.crates.io/crates}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

append_portable_atomic() { # $1 = Cargo.toml
  grep -q "dependencies.portable-atomic" "$1" && return 0
  printf '\n[dependencies.portable-atomic]\nversion = "1"\nfeatures = ["fallback"]\n' >> "$1"
}

fetch_crate() { # name version dest_dir
  local name="$1" ver="$2" dest="$3"
  local base
  echo "  fetch $name $ver"
  rm -f "$WORK/$name-$ver.crate"
  for base in $CRATES_URLS; do
    if curl -fL --retry 3 --retry-delay 2 --retry-all-errors \
      --connect-timeout 15 --max-time 300 \
      -o "$WORK/$name-$ver.crate" "$base/$name/$name-$ver.crate"; then
      break
    fi
  done
  [ -s "$WORK/$name-$ver.crate" ] || {
    echo "错误：无法下载 $name $ver（尝试：$CRATES_URLS）" >&2
    exit 1
  }
  tar xzf "$WORK/$name-$ver.crate" -C "$WORK"
  mv "$WORK/$name-$ver" "$dest"
  rm -f "$dest/Cargo.lock" "$dest/Cargo.toml.orig"
}

echo "== prepare MIPS source: $DEST =="
rm -rf "$DEST"
mkdir -p "$DEST"

# 1) 复制仓库源码子集。
( cd "$REPO" && tar -cf - \
    Cargo.toml Cargo.lock crates vendor certs client-gui/ui-dist ) \
  | ( cd "$DEST" && tar -xf - )

mkdir -p "$DEST/vendor"

# 2a) ring 平替：scytale-ring 源码，包名/版本改成 ring 0.17.14。
fetch_crate scytale-ring 0.10.1 "$DEST/vendor/ring"
sed -i 's/^name = "scytale-ring"/name = "ring"/; s/^version = "0.10.1"/version = "0.17.14"/' \
  "$DEST/vendor/ring/Cargo.toml"
grep -q '^name = "ring"' "$DEST/vendor/ring/Cargo.toml" || {
  echo "错误：vendor/ring 改名失败" >&2; exit 1; }

# 2b) scytale：features.rs 的 AtomicU64（mipsel 无 64 位原子）→ portable-atomic。
fetch_crate scytale 0.10.3 "$DEST/vendor/scytale"
perl -0pi -e 's/use core::sync::atomic::\{AtomicU64, Ordering\};/use portable_atomic::{AtomicU64, Ordering};/' \
  "$DEST/vendor/scytale/src/features.rs"
append_portable_atomic "$DEST/vendor/scytale/Cargo.toml"

# 2c) gotatun：两处 AtomicU64 → portable-atomic。
fetch_crate gotatun 0.9.2 "$DEST/vendor/gotatun"
for f in noise/session.rs noise/rate_limiter.rs; do
  perl -0pi -e 's/use std::sync::atomic::\{AtomicU64, Ordering\};/use portable_atomic::{AtomicU64, Ordering};/' \
    "$DEST/vendor/gotatun/src/$f"
done
append_portable_atomic "$DEST/vendor/gotatun/Cargo.toml"

# 3) 接进 [patch.crates-io]。
python3 - "$DEST/Cargo.toml" <<'PY'
import sys
path = sys.argv[1]
text = open(path).read()
anchor = 'nix = { path = "vendor/nix" }'
for line in (
    'ring = { path = "vendor/ring" }',
    'scytale = { path = "vendor/scytale" }',
    'gotatun = { path = "vendor/gotatun" }',
):
    if line not in text:
        text = text.replace(anchor, anchor + "\n" + line, 1)
open(path, "w").write(text)
PY

echo "== done: $DEST =="
