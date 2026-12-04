#!/usr/bin/env bash
# Build an OpenWrt .ipk from an already cross-compiled TaroMesh binary.
#
#   make-ipk.sh <binary> <ipk-arch> <version> <plain|compressed> <out-dir> [repo-root]
#
# Produces:
#   <out-dir>/taromesh_<version>_<ipk-arch>_<variant>.ipk
set -euo pipefail

BIN="${1:?binary required}"
ARCH="${2:?ipk arch required}"
VERSION="${3:?version required}"
VARIANT="${4:?plain|compressed required}"
OUT="${5:?out dir required}"
REPO="${6:-$(cd "$(dirname "$0")/../.." && pwd)}"

case "$VARIANT" in plain|compressed) ;; *) echo "variant must be plain or compressed" >&2; exit 2 ;; esac
[ -f "$BIN" ] || { echo "binary not found: $BIN" >&2; exit 1; }
[ -f "$REPO/openwrt/package/taromesh/files/taromesh.init" ] || {
  echo "openwrt package files not found under $REPO" >&2; exit 1;
}

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
STAGE="$WORK/data"
CONTROL="$WORK/control"
mkdir -p "$STAGE" "$CONTROL" "$OUT"

mkdir -p "$STAGE/usr/bin" "$STAGE/etc/init.d" "$STAGE/etc/taromesh/certs" \
  "$STAGE/etc/rc.d" "$STAGE/usr/sbin" "$STAGE/usr/lib/lua/luci/controller"
if [ "$VARIANT" = "plain" ]; then
  install -m 0755 "$BIN" "$STAGE/usr/bin/taromesh"
else
  mkdir -p "$STAGE/usr/lib/taromesh"
  gzip -9 -c "$BIN" > "$STAGE/usr/lib/taromesh/taromesh.gz"
  chmod 0644 "$STAGE/usr/lib/taromesh/taromesh.gz"
fi
install -m 0755 "$REPO/openwrt/package/taromesh/files/taromesh.init" "$STAGE/etc/init.d/taromesh"
install -m 0644 "$REPO/openwrt/package/taromesh/files/config.ini" "$STAGE/etc/taromesh/config.ini"
install -m 0755 "$REPO/openwrt/package/taromesh/files/taromesh-update.sh" "$STAGE/usr/sbin/taromesh-update"
install -m 0644 "$REPO/openwrt/package/taromesh/files/taromesh.lua" "$STAGE/usr/lib/lua/luci/controller/taromesh.lua"
install -m 0644 "$REPO/openwrt/package/taromesh/files/certs/dev-ca.crt" "$STAGE/etc/taromesh/certs/dev-ca.crt"
ln -sf ../init.d/taromesh "$STAGE/etc/rc.d/S95taromesh"

SIZE="$(du -sk "$STAGE" | awk '{print $1}')"
cat > "$CONTROL/control" <<CTL
Package: taromesh
Version: ${VERSION}-1
Depends: kmod-tun, libpthread, ip-full
Source: https://github.com/taromesh/taromesh
Section: net
Priority: optional
Maintainer: TaroMesh contributors
Architecture: ${ARCH}
Installed-Size: ${SIZE}
Description: TaroMesh mesh networking node
 WireGuard mesh, port publishing, QUIC/SCTP data plane.
CTL

( cd "$CONTROL" && tar --numeric-owner --owner=0 --group=0 -czf "$WORK/control.tar.gz" ./control )
( cd "$STAGE" && tar --numeric-owner --owner=0 --group=0 -czf "$WORK/data.tar.gz" . )
printf '2.0\n' > "$WORK/debian-binary"

IPK="$OUT/taromesh_${VERSION}_${ARCH}_${VARIANT}.ipk"
( cd "$WORK" && ar r "$IPK" debian-binary control.tar.gz data.tar.gz >/dev/null )
echo "$IPK"
