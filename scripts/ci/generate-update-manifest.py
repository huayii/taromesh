#!/usr/bin/env python3
"""Generate update-artifacts.json for TaroMesh web-server auto-update.

Scans release assets named:
  TaroMesh-<ver>-x64.zip / TaroMesh-<ver>-arm64.zip (Windows portable)
  TaroMesh-Setup-<ver>-x64.exe / ...-arm64.exe (Windows installer)
  taromesh-desktop-<ver>-linux-x86_64.zip / ...-aarch64.zip (Linux desktop portable)
  taromesh-desktop-<ver>-linux-x86_64.run / ...-aarch64.run (Linux desktop installer)
  taromesh-macos-<ver>.zip (Apple Silicon) / taromesh-macos-aarch64-<ver>.zip
  taromesh-macos-x86_64-<ver>.zip
  taromesh-android-[release-|debug-]universal-<ver>.apk
  taromesh-openwrt-<release>-<ipk-arch>-<plain|compressed>-<ver>.ipk

The generated file can be imported with scripts/ci/import-update-artifacts.py.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
from pathlib import Path

# Legacy (arch-only, no runtime in filename) OpenWrt assets.
OPENWRT_ARCH = {
    "aarch64_cortex-a53": "aarch64",
    "aarch64_cortex-a72": "aarch64",
    "arm_cortex-a7_neon-vfpv4": "arm",
    "arm_cortex-a9_vfpv3-d16": "arm",
    "mipsel_24kc": "mips",
    "mips_24kc": "mips",
    "x86_64": "x86_64",
}
PREFERRED_VARIANT = {"aarch64": "plain", "arm": "plain", "x86_64": "plain", "mips": "compressed"}


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def shape(
    platform: str,
    arch: str = "",
    runtime: str = "",
    install_kind: str = "",
    variant: str = "",
    upgrade_mode: str = "",
) -> dict:
    return {
        "platform": platform,
        "arch": arch,
        "runtime": runtime,
        "install_kind": install_kind,
        "variant": variant,
        "upgrade_mode": upgrade_mode,
    }


def parse_name(name: str, version: str):
    """Return the update shape for a release asset, or None for manual-only assets."""
    v = re.escape(version)

    # Windows: installer and portable have the same app layout, but different
    # install_kind/upgrade_mode. Installer rows are published behind the
    # --enable-installer-autoupdate switch.
    m = re.match(rf"TaroMesh-Setup-{v}-(x64|arm64)\.exe$", name)
    if m:
        arch = {"x64": "x86_64", "arm64": "aarch64"}[m.group(1)]
        return shape("windows", arch, "", "installed", "nsis", "run-installer")
    m = re.match(rf"TaroMesh-{v}-(x64|arm64)\.zip$", name)
    if m:
        arch = {"x64": "x86_64", "arm64": "aarch64"}[m.group(1)]
        return shape("windows", arch, "", "portable", "zip", "replace-dir")
    # Historical Windows release asset naming.
    m = re.match(rf"taromesh-windows-(x86_64|aarch64)-{v}\.zip$", name)
    if m:
        return shape("windows", m.group(1), "", "portable", "zip", "replace-dir")

    # Linux desktop (not server / web-server).
    m = re.match(rf"taromesh-desktop-{v}-linux-(x86_64|aarch64)\.zip$", name)
    if m:
        return shape("linux", m.group(1), "", "portable", "zip", "replace-dir")
    m = re.match(rf"taromesh-desktop-{v}-linux-(x86_64|aarch64)\.run$", name)
    if m:
        return shape("linux", m.group(1), "", "installed", "run", "run-installer")
    # Historical Linux update asset naming (legacy row).
    if name.startswith("taromesh-linux-") and name.endswith(f"{version}.tar.gz"):
        return shape("linux", "x86_64")

    # macOS: the auto-update payload is always the zip containing TaroMesh.app.
    # DMG remains a manual installer and is intentionally not registered here.
    m = re.match(rf"taromesh-macos-(aarch64|x86_64)-{v}\.zip$", name) or re.match(
        rf"taromesh-macos-{v}-(aarch64|x86_64)\.zip$", name
    )
    if m:
        return shape("macos", m.group(1), "", "app", "app", "replace-app")
    if re.match(rf"taromesh-macos-{v}\.zip$", name):
        return shape("macos", "aarch64", "", "app", "app", "replace-app")

    # Android APK (system installer side-load).
    m = re.match(rf"taromesh-android-(release-|debug-)?universal-{v}\.apk$", name)
    if m:
        return shape("android", "", "", "apk", "apk", "apk")

    # OpenWrt / NanoPi: release + exact opkg arch + plain/compressed variant.
    m = re.match(
        rf"taromesh-openwrt-(\d+\.\d+)-([A-Za-z0-9_\-]+)-(plain|compressed)-{v}\.ipk$",
        name,
    )
    if m:
        release, ipk_arch, variant = m.groups()
        return shape(
            "openwrt",
            ipk_arch,
            f"openwrt-{release}",
            "opkg",
            f"ipk-{variant}",
            "opkg",
        )
    # Historical OpenWrt naming: one preferred variant per update arch, no runtime.
    m = re.match(rf"taromesh-openwrt-([A-Za-z0-9_\-]+)-(plain|compressed)-{v}\.ipk$", name)
    if m:
        ipk_arch, variant = m.groups()
        update_arch = OPENWRT_ARCH.get(ipk_arch)
        if not update_arch:
            return None
        if variant != PREFERRED_VARIANT.get(update_arch, "plain"):
            return None
        # Empty new fields = legacy row for old clients/old servers.
        return shape("openwrt", update_arch)
    return None


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--assets", required=True, help="directory containing release assets")
    ap.add_argument("--version", required=True)
    ap.add_argument("--version-code", type=int, default=2)
    ap.add_argument("--tag", required=True)
    ap.add_argument("--repo", default="taromesh/taromesh")
    ap.add_argument("--channel", default="stable")
    ap.add_argument("--out", required=True)
    ap.add_argument(
        "--enable-installer-autoupdate",
        action="store_true",
        help="publish installed desktop installer rows for auto-update (default: unpublished)",
    )
    ap.add_argument(
        "--ios-store-url",
        default="",
        help="optional App Store / download URL; emits a link-only iOS update row",
    )
    args = ap.parse_args()

    assets_dir = Path(args.assets)
    entries = {}
    for path in sorted(assets_dir.iterdir()):
        if not path.is_file():
            continue
        parsed = parse_name(path.name, args.version)
        if not parsed:
            continue
        key = (
            parsed["platform"],
            parsed["arch"],
            parsed["runtime"],
            parsed["install_kind"],
            parsed["variant"],
        )
        if key in entries:
            continue
        published = True
        if parsed["upgrade_mode"] == "run-installer" and not args.enable_installer_autoupdate:
            # Installed desktop falls back to the portable zip until this is enabled.
            published = False
        entry = {
            "platform": parsed["platform"],
            "arch": parsed["arch"],
            "runtime": parsed["runtime"],
            "install_kind": parsed["install_kind"],
            "variant": parsed["variant"],
            "upgrade_mode": parsed["upgrade_mode"],
            "channel": args.channel,
            "version": args.version,
            "version_code": args.version_code,
            "url_type": "external",
            "file_name": path.name,
            "url": f"https://github.com/{args.repo}/releases/download/{args.tag}/{path.name}",
            "sha256": sha256(path),
            "size": path.stat().st_size,
            "notes": f"TaroMesh {args.version}",
            "min_version": "",
            "published": published,
        }
        entries[key] = entry

    # 旧 OpenWrt 更新器只上报 arch=aarch64，不区分 runtime。历史上这个通用
    # aarch64 资产是 23.05 构建，但存量 0.1.9 的 NanoPi-R2S 运行 OpenWrt 19.07；
    # 23.05 包会被包内 runtime 守卫拒绝。让 legacy aarch64 槽位指向 19.07 的
    # aarch64_cortex-a53 plain 包，安装后更新器会按设备实际 runtime 选择精确槽位。
    legacy_aarch64 = ("openwrt", "aarch64", "", "", "")
    aarch64_1907 = ("openwrt", "aarch64_cortex-a53", "openwrt-19.07", "opkg", "ipk-plain")
    if legacy_aarch64 in entries and aarch64_1907 in entries:
        preferred = entries[aarch64_1907]
        for field in ("url", "file_name", "sha256", "size"):
            entries[legacy_aarch64][field] = preferred[field]

    if args.ios_store_url.strip():
        entries[("ios", "", "", "store", "link")] = {
            "platform": "ios",
            "arch": "",
            "runtime": "",
            "install_kind": "store",
            "variant": "link",
            "upgrade_mode": "store-link",
            "channel": args.channel,
            "version": args.version,
            "version_code": args.version_code,
            "url_type": "external",
            "file_name": "",
            "url": args.ios_store_url.strip(),
            "sha256": "",
            "size": 0,
            "notes": f"TaroMesh {args.version}",
            "min_version": "",
            "published": True,
        }

    manifest = {
        "version": args.version,
        "version_code": args.version_code,
        "channel": args.channel,
        "tag": args.tag,
        "artifacts": list(entries.values()),
    }
    out = Path(args.out)
    out.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {out} with {len(entries)} update entries")
    for e in manifest["artifacts"]:
        label = "/".join(
            part for part in (e["platform"], e["arch"], e["runtime"], e["install_kind"], e["variant"]) if part
        )
        print(f"  {label:55s} published={e['published']} {e['file_name']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
