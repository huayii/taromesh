#!/usr/bin/env python3
import importlib.util
import hashlib
import json
import os
import shutil
import sys
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("manifest", ROOT / "generate-update-manifest.py")
manifest = importlib.util.module_from_spec(spec)
spec.loader.exec_module(manifest)


def shape(parsed):
    return (
        parsed["platform"],
        parsed["arch"],
        parsed["runtime"],
        parsed["install_kind"],
        parsed["variant"],
        parsed["upgrade_mode"],
    )


class ParseNameTests(unittest.TestCase):
    def test_windows_portable_and_installer_are_distinct(self):
        self.assertEqual(
            shape(manifest.parse_name("TaroMesh-0.1.3-x64.zip", "0.1.3")),
            ("windows", "x86_64", "", "portable", "zip", "replace-dir"),
        )
        self.assertEqual(
            shape(manifest.parse_name("TaroMesh-Setup-0.1.3-x64.exe", "0.1.3")),
            ("windows", "x86_64", "", "installed", "nsis", "run-installer"),
        )
        self.assertEqual(
            shape(manifest.parse_name("TaroMesh-Setup-0.1.3-arm64.exe", "0.1.3")),
            ("windows", "aarch64", "", "installed", "nsis", "run-installer"),
        )

    def test_linux_desktop_zip_and_run_are_updates_but_servers_are_not(self):
        self.assertEqual(
            shape(manifest.parse_name("taromesh-desktop-0.1.3-linux-x86_64.zip", "0.1.3")),
            ("linux", "x86_64", "", "portable", "zip", "replace-dir"),
        )
        self.assertEqual(
            shape(manifest.parse_name("taromesh-desktop-0.1.3-linux-aarch64.run", "0.1.3")),
            ("linux", "aarch64", "", "installed", "run", "run-installer"),
        )
        for name in (
            "taromesh-server-0.1.3-linux-x86_64.zip",
            "taromesh-server-0.1.3-linux-x86_64.run",
            "taromesh-web-server-0.1.3-linux-aarch64.zip",
            "taromesh-web-server-0.1.3-linux-aarch64.run",
        ):
            self.assertIsNone(manifest.parse_name(name, "0.1.3"), name)

    def test_old_version_asset_does_not_match(self):
        self.assertIsNone(manifest.parse_name("TaroMesh-0.1.2-x64.zip", "0.1.3"))

    def test_macos_zip_is_app_bundle_and_dmg_is_manual(self):
        self.assertEqual(
            shape(manifest.parse_name("taromesh-macos-0.1.5.zip", "0.1.5")),
            ("macos", "aarch64", "", "app", "app", "replace-app"),
        )
        self.assertEqual(
            shape(manifest.parse_name("taromesh-macos-0.1.5-x86_64.zip", "0.1.5")),
            ("macos", "x86_64", "", "app", "app", "replace-app"),
        )
        self.assertIsNone(manifest.parse_name("taromesh-macos-0.1.5.dmg", "0.1.5"))

    def test_android_release_apk_is_update_package(self):
        self.assertEqual(
            shape(manifest.parse_name("taromesh-android-release-universal-0.1.5.apk", "0.1.5")),
            ("android", "", "", "apk", "apk", "apk"),
        )
        self.assertEqual(
            shape(manifest.parse_name("taromesh-android-universal-0.1.5.apk", "0.1.5")),
            ("android", "", "", "apk", "apk", "apk"),
        )
        self.assertIsNone(manifest.parse_name("taromesh-android-release-universal-0.1.4.apk", "0.1.5"))

    def test_openwrt_runtime_arch_and_variant_are_preserved(self):
        cases = [
            (
                "taromesh-openwrt-18.06-mips_24kc-plain-0.1.9.ipk",
                ("openwrt", "mips_24kc", "openwrt-18.06", "opkg", "ipk-plain", "opkg"),
            ),
            (
                "taromesh-openwrt-19.07-mipsel_24kc-compressed-0.1.9.ipk",
                ("openwrt", "mipsel_24kc", "openwrt-19.07", "opkg", "ipk-compressed", "opkg"),
            ),
            (
                "taromesh-openwrt-23.05-aarch64_cortex-a53-plain-0.1.9.ipk",
                ("openwrt", "aarch64_cortex-a53", "openwrt-23.05", "opkg", "ipk-plain", "opkg"),
            ),
        ]
        for name, expected in cases:
            self.assertEqual(shape(manifest.parse_name(name, "0.1.9")), expected, name)

    def test_legacy_openwrt_names_remain_legacy_preferred_variant(self):
        self.assertEqual(
            shape(manifest.parse_name("taromesh-openwrt-mipsel_24kc-compressed-0.1.9.ipk", "0.1.9")),
            ("openwrt", "mips", "", "", "", ""),
        )
        # Legacy asset names never publish the non-preferred variant.
        self.assertIsNone(
            manifest.parse_name("taromesh-openwrt-mipsel_24kc-plain-0.1.9.ipk", "0.1.9")
        )


class ManifestMainTests(unittest.TestCase):
    def test_installer_rows_are_gated_and_ios_link_is_emitted(self):
        # Some sandboxes cannot write the OS temp dir; keep test scratch in the
        # repository's writable .tmp directory (also available in CI).
        scratch = ROOT.parent.parent / ".tmp"
        scratch.mkdir(exist_ok=True)
        root = scratch / f"test-update-manifest-{os.getpid()}"
        shutil.rmtree(root, ignore_errors=True)
        root.mkdir(parents=True, exist_ok=True)
        try:
            assets = root / "assets"
            assets.mkdir()
            for name in (
                "TaroMesh-0.2.0-x64.zip",
                "TaroMesh-Setup-0.2.0-x64.exe",
                "taromesh-openwrt-19.07-mipsel_24kc-plain-0.2.0.ipk",
                "taromesh-openwrt-19.07-mipsel_24kc-compressed-0.2.0.ipk",
            ):
                (assets / name).write_bytes(name.encode())
            out = root / "update-artifacts.json"
            argv = [
                "generate-update-manifest.py",
                "--assets",
                str(assets),
                "--version",
                "0.2.0",
                "--version-code",
                "3",
                "--tag",
                "v0.2.0",
                "--out",
                str(out),
                "--ios-store-url",
                "https://apps.apple.com/app/taromesh/id1",
            ]
            with mock.patch.object(sys, "argv", argv):
                self.assertEqual(manifest.main(), 0)
            data = json.loads(out.read_text(encoding="utf-8"))
            entries = {
                (a["platform"], a["install_kind"], a["variant"]): a for a in data["artifacts"]
            }
            self.assertTrue(entries[("windows", "portable", "zip")]["published"])
            self.assertFalse(entries[("windows", "installed", "nsis")]["published"])
            self.assertTrue(entries[("openwrt", "opkg", "ipk-plain")]["published"])
            self.assertTrue(entries[("openwrt", "opkg", "ipk-compressed")]["published"])
            ios = entries[("ios", "store", "link")]
            self.assertEqual(ios["upgrade_mode"], "store-link")
            self.assertEqual(ios["sha256"], "")
            self.assertEqual(ios["url"], "https://apps.apple.com/app/taromesh/id1")
            self.assertEqual(entries[("openwrt", "opkg", "ipk-plain")]["runtime"], "openwrt-19.07")
        finally:
            shutil.rmtree(root, ignore_errors=True)

    def test_legacy_aarch64_prefers_openwrt_1907_for_nanopi_r2s(self):
        scratch = ROOT.parent.parent / ".tmp"
        scratch.mkdir(exist_ok=True)
        root = scratch / f"test-update-manifest-aarch64-{os.getpid()}"
        shutil.rmtree(root, ignore_errors=True)
        root.mkdir(parents=True, exist_ok=True)
        try:
            assets = root / "assets"
            assets.mkdir()
            old_name = "taromesh-openwrt-aarch64_cortex-a53-plain-0.2.1.ipk"
            nanopi_name = "taromesh-openwrt-19.07-aarch64_cortex-a53-plain-0.2.1.ipk"
            (assets / old_name).write_bytes(b"23.05-generic")
            (assets / nanopi_name).write_bytes(b"19.07-nanopi")
            out = root / "update-artifacts.json"
            argv = [
                "generate-update-manifest.py",
                "--assets",
                str(assets),
                "--version",
                "0.2.1",
                "--version-code",
                "12",
                "--tag",
                "v0.2.1",
                "--out",
                str(out),
            ]
            with mock.patch.object(sys, "argv", argv):
                self.assertEqual(manifest.main(), 0)
            data = json.loads(out.read_text(encoding="utf-8"))
            rows = {
                (a["arch"], a["runtime"], a["install_kind"], a["variant"]): a
                for a in data["artifacts"]
            }
            legacy = rows[("aarch64", "", "", "")]
            # 旧 0.1.9 的 NanoPi 只发 arch=aarch64；不能拿到 23.05 包。
            self.assertEqual(legacy["file_name"], nanopi_name)
            self.assertEqual(legacy["sha256"], hashlib.sha256(b"19.07-nanopi").hexdigest())
            self.assertEqual(legacy["size"], len(b"19.07-nanopi"))
            self.assertEqual(legacy["runtime"], "")
            self.assertEqual(legacy["upgrade_mode"], "")
            self.assertNotIn(old_name, [a["file_name"] for a in data["artifacts"]])
            exact = rows[("aarch64_cortex-a53", "openwrt-19.07", "opkg", "ipk-plain")]
            self.assertEqual(exact["file_name"], nanopi_name)
        finally:
            shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    unittest.main()
