#!/usr/bin/env python3
"""Generate update-artifacts.json for TaroMesh web-server auto-update.

Scans release assets named:
  TaroMesh-<ver>-x64.zip / TaroMesh-<ver>-arm64.zip (Windows portable/update)
  taromesh-desktop-<ver>-linux-x86_64.zip / ...-aarch64.zip (Linux desktop)
  taromesh-macos-<ver>.zip (Apple Silicon) / taromesh-macos-aarch64-<ver>.zip
  taromesh-macos-x86_64-<ver>.zip
  taromesh-android-[release-|debug-]universal-<ver>.apk
  taromesh-openwrt-<ipk-arch>-<plain|compressed>-<ver>.ipk

The generated file can be imported with scripts/ci/import-update-artifacts.py.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
from pathlib import Path

OPENWRT_ARCH = {
    "aarch64_cortex-a53": "aarch64",
    "aarch64_cortex-a72": "aarch64",
    "arm_cortex-a7_neon-vfpv4": "arm",
    "arm_cortex-a9_vfpv3-d16": "arm",
    "mipsel_24kc": "mips",
    "mips_24kc": "mips",
    "x86_64": "x86_64",
}
# Preferred ipk variant for auto-update per update arch.
PREFERRED_VARIANT = {"aarch64": "plain", "arm": "plain", "x86_64": "plain", "mips": "compressed"}


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def parse_name(name: str, version: str):
    v = re.escape(version)
    # 新发布格式：安装程序只供手动安装；自动更新使用与安装目录同布局的绿色 zip。
    m = re.match(rf"TaroMesh-{v}-(x64|arm64)\.zip$", name)
    if m:
        return "windows", {"x64": "x86_64", "arm64": "aarch64"}[m.group(1)]
    m = re.match(rf"taromesh-desktop-{v}-linux-(x86_64|aarch64)\.zip$", name)
    if m:
        return "linux", m.group(1)
    # 兼容历史发布资产命名。
    m = re.match(rf"taromesh-windows-(x86_64|aarch64)-{v}\.zip$", name)
    if m:
        return "windows", m.group(1)
    if name.startswith("taromesh-linux-") and name.endswith(f"{version}.tar.gz"):
        return "linux", "x86_64"
    m = re.match(rf"taromesh-macos-(aarch64|x86_64)-{v}\.zip$", name) or re.match(
        rf"taromesh-macos-{v}-(aarch64|x86_64)\.zip$", name
    )
    if m:
        return "macos", m.group(1)
    # release.yml 的 Apple Silicon 便携包不带架构后缀（官网下载页也用它）。
    if re.match(rf"taromesh-macos-{v}\.zip$", name):
        return "macos", "aarch64"
    # 正式包带 release-，调试构建带 debug-；两者都可更新，正式包优先。
    m = re.match(rf"taromesh-android-(release-|debug-)?universal-{re.escape(version)}\.apk$", name)
    if m:
        return "android", ""
    m = re.match(rf"taromesh-openwrt-([A-Za-z0-9_\-]+)-(plain|compressed)-{re.escape(version)}\.ipk$", name)
    if m:
        ipk_arch, variant = m.group(1), m.group(2)
        update_arch = OPENWRT_ARCH.get(ipk_arch)
        if not update_arch:
            return None
        return "openwrt", (update_arch, variant)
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
    args = ap.parse_args()

    assets_dir = Path(args.assets)
    entries = {}
    for path in sorted(assets_dir.iterdir()):
        if not path.is_file():
            continue
        parsed = parse_name(path.name, args.version)
        if not parsed:
            continue
        platform, arch = parsed
        variant = None
        if platform == "openwrt":
            arch, variant = arch
        key = (platform, arch)
        entry = {
            "platform": platform,
            "arch": arch,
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
            "published": True,
        }
        if platform == "openwrt":
            preferred = PREFERRED_VARIANT.get(arch, "plain")
            if variant != preferred:
                # Keep both ipk variants downloadable, but only register the preferred
                # one for auto-update (web-server has one row per platform/arch/version).
                continue
        entries[key] = entry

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
        print(f"  {e['platform']:8s} {e['arch'] or '-':10s} {e['file_name']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
