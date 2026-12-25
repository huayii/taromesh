#!/usr/bin/env python3
import importlib.util
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("manifest", ROOT / "generate-update-manifest.py")
manifest = importlib.util.module_from_spec(spec)
spec.loader.exec_module(manifest)


class ParseNameTests(unittest.TestCase):
    def test_windows_portable_zips_map_to_updater_arches(self):
        self.assertEqual(manifest.parse_name("TaroMesh-0.1.3-x64.zip", "0.1.3"), ("windows", "x86_64"))
        self.assertEqual(manifest.parse_name("TaroMesh-0.1.3-arm64.zip", "0.1.3"), ("windows", "aarch64"))

    def test_windows_installer_is_not_an_update_package(self):
        self.assertIsNone(manifest.parse_name("TaroMesh-Setup-0.1.3-x64.exe", "0.1.3"))

    def test_linux_desktop_zip_is_update_package(self):
        self.assertEqual(manifest.parse_name("taromesh-desktop-0.1.3-linux-x86_64.zip", "0.1.3"), ("linux", "x86_64"))
        self.assertEqual(manifest.parse_name("taromesh-desktop-0.1.3-linux-aarch64.zip", "0.1.3"), ("linux", "aarch64"))

    def test_server_packages_are_not_client_updates(self):
        for name in ("taromesh-server-0.1.3-linux-x86_64.zip", "taromesh-web-server-0.1.3-linux-aarch64.zip", "taromesh-desktop-0.1.3-linux-x86_64.run"):
            self.assertIsNone(manifest.parse_name(name, "0.1.3"), name)

    def test_old_version_asset_does_not_match(self):
        self.assertIsNone(manifest.parse_name("TaroMesh-0.1.2-x64.zip", "0.1.3"))

    def test_macos_release_asset_names(self):
        self.assertEqual(manifest.parse_name("taromesh-macos-0.1.5.zip", "0.1.5"), ("macos", "aarch64"))
        self.assertEqual(manifest.parse_name("taromesh-macos-0.1.5-x86_64.zip", "0.1.5"), ("macos", "x86_64"))
        self.assertEqual(manifest.parse_name("taromesh-macos-aarch64-0.1.5.zip", "0.1.5"), ("macos", "aarch64"))

    def test_android_release_apk_is_update_package(self):
        self.assertEqual(manifest.parse_name("taromesh-android-release-universal-0.1.5.apk", "0.1.5"), ("android", ""))
        self.assertEqual(manifest.parse_name("taromesh-android-universal-0.1.5.apk", "0.1.5"), ("android", ""))
        self.assertIsNone(manifest.parse_name("taromesh-android-release-universal-0.1.4.apk", "0.1.5"))


if __name__ == "__main__":
    unittest.main()
