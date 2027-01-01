#!/usr/bin/env python3
import hashlib
import importlib.util
import json
import os
import shutil
import unittest
from contextlib import contextmanager
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "upload-update-artifacts.py"
spec = importlib.util.spec_from_file_location("upload_update_artifacts", SCRIPT)
uploader = importlib.util.module_from_spec(spec)
spec.loader.exec_module(uploader)

SCRATCH = SCRIPT.parents[1] / ".tmp"


@contextmanager
def scratch(tag: str):
    # Keep scratch in the workspace; some sandboxes cannot create ACL-restricted
    # directories under the OS temp directory.
    SCRATCH.mkdir(exist_ok=True)
    root = SCRATCH / f"test-upload-{tag}-{os.getpid()}"
    shutil.rmtree(root, ignore_errors=True)
    root.mkdir(parents=True, exist_ok=True)
    try:
        yield root
    finally:
        shutil.rmtree(root, ignore_errors=True)


def write_release(root: Path, data: bytes = b"artifact-bytes", tamper_sha: bool = False):
    blob = root / "TaroMesh-0.1.9-x64.zip"
    blob.write_bytes(data)
    sha = hashlib.sha256(data).hexdigest()
    manifest = {
        "version": "0.1.9",
        "artifact": [
            {
                "platform": "windows",
                "arch": "x86_64",
                "channel": "stable",
                "version": "0.1.9",
                "version_code": 10,
                "url_type": "external",
                "file_name": blob.name,
                "url": "https://github.com/example/releases/download/v0.1.9/asset",
                "sha256": "0" * 64 if tamper_sha else sha,
                "size": len(data),
                "notes": "TaroMesh 0.1.9",
                "min_version": "",
                "published": True,
            }
        ],
    }
    manifest["artifacts"] = manifest.pop("artifact")
    (root / "update-artifacts.json").write_text(json.dumps(manifest), encoding="utf-8")
    return manifest["artifacts"][0]


class LoadItemsTests(unittest.TestCase):
    def test_directory_and_manifest_path_both_load_local_items(self):
        with scratch("load") as root:
            raw = write_release(root)
            for target in (root, root / "update-artifacts.json"):
                assets_dir, items = uploader.load_items(str(target))
                self.assertEqual(assets_dir, root)
                self.assertEqual(len(items), 1)
                self.assertEqual(items[0]["local_path"], (root / raw["file_name"]).resolve())
                self.assertEqual(items[0]["sha256"], raw["sha256"])
                self.assertEqual(items[0]["size"], raw["size"])

    def test_sha_mismatch_fails_before_network(self):
        with scratch("sha") as root:
            write_release(root, tamper_sha=True)
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                uploader.load_items(str(root))

    def test_missing_local_file_is_reported(self):
        with scratch("missing") as root:
            write_release(root)
            (root / "TaroMesh-0.1.9-x64.zip").unlink()
            with self.assertRaises(FileNotFoundError):
                uploader.load_items(str(root))

    def test_file_name_cannot_escape_release_dir(self):
        with scratch("escape") as root:
            raw = write_release(root)
            manifest = json.loads((root / "update-artifacts.json").read_text(encoding="utf-8"))
            manifest["artifacts"][0]["file_name"] = "../outside.bin"
            (root / "update-artifacts.json").write_text(json.dumps(manifest), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "越出制品目录"):
                uploader.load_items(str(root))
            self.assertEqual(raw["version"], "0.1.9")


class RowMatchTests(unittest.TestCase):
    def setUp(self):
        self.item = {
            "platform": "windows",
            "arch": "x86_64",
            "channel": "stable",
            "version": "0.1.9",
            "version_code": 10,
            "notes": "TaroMesh 0.1.9",
            "min_version": "",
            "published": True,
            "sha256": "a" * 64,
            "size": 123,
            "file_name": "TaroMesh-0.1.9-x64.zip",
        }

    def test_same_key_ignores_case_and_requires_all_fields(self):
        row = {"platform": "Windows", "arch": "X86_64", "channel": "STABLE", "version": "0.1.9"}
        self.assertTrue(uploader.same_key(row, self.item))
        self.assertFalse(uploader.same_key({**row, "arch": "aarch64"}, self.item))
        self.assertFalse(uploader.same_key({**row, "channel": "beta"}, self.item))
        item = {**self.item, "runtime": "openwrt-19.07", "install_kind": "opkg", "variant": "ipk-plain"}
        self.assertTrue(uploader.same_key({**row, "runtime": "openwrt-19.07", "install_kind": "opkg", "variant": "ipk-plain"}, item))
        self.assertFalse(uploader.same_key({**row, "runtime": "openwrt-23.05", "install_kind": "opkg", "variant": "ipk-plain"}, item))
        self.assertFalse(uploader.same_key({**row, "runtime": "openwrt-19.07", "install_kind": "opkg", "variant": "ipk-compressed"}, item))

    def test_same_local_requires_identical_published_local_row(self):
        good = {
            "url_type": "local",
            "sha256": "A" * 64,
            "size": 123,
            "version_code": 10,
            "notes": "TaroMesh 0.1.9",
            "min_version": "",
            "published": True,
        }
        self.assertTrue(uploader.same_local(good, self.item))
        self.assertFalse(uploader.same_local({**good, "url_type": "external"}, self.item))
        self.assertFalse(uploader.same_local({**good, "published": False}, self.item))
        self.assertFalse(uploader.same_local({**good, "sha256": "b" * 64}, self.item))
        self.assertFalse(uploader.same_local({**good, "size": 124}, self.item))

    def test_remote_rel_path_uses_universal_for_empty_arch(self):
        self.assertEqual(
            uploader.remote_rel_path(self.item),
            "windows/x86_64/0.1.9/aaaaaaaaaaaaaaaa-TaroMesh-0.1.9-x64.zip",
        )
        self.assertEqual(
            uploader.remote_rel_path({**self.item, "platform": "android", "arch": ""}),
            "android/universal/0.1.9/aaaaaaaaaaaaaaaa-TaroMesh-0.1.9-x64.zip",
        )


if __name__ == "__main__":
    unittest.main()
