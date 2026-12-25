#!/usr/bin/env python3
"""Linux 桌面安装包必须包含可执行的 taromesh-updater。"""
import io
import shutil
import subprocess
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PWSH = shutil.which("pwsh")
MARKER = b"\n__TAROMESH_PAYLOAD_BELOW__\n"


def run_packager(bin_dir: Path, out_dir: Path) -> subprocess.CompletedProcess:
    return subprocess.run(
        [
            PWSH, "-NoProfile", "-File", str(ROOT / "scripts/package-linux-installer.ps1"),
            "-Desktop", "-Repo", str(ROOT), "-BinDir", str(bin_dir), "-OutDir", str(out_dir),
            "-Version", "0.0.0", "-Arch", "x86_64",
        ],
        capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120,
    )


@unittest.skipUnless(PWSH, "pwsh is required to exercise the Linux packager")
class LinuxDesktopPackagingTests(unittest.TestCase):
    def test_packager_requires_updater_and_ships_it_executable(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            bin_dir = tmp_path / "bin"
            out_dir = tmp_path / "out"
            bin_dir.mkdir()
            for name in ("client", "client-gui", "service-installer", "taromesh-tray", "ipc-probe"):
                (bin_dir / name).write_bytes(b"stub")

            missing = run_packager(bin_dir, out_dir)
            self.assertNotEqual(missing.returncode, 0, "missing updater must fail packaging")
            self.assertIn("taromesh-updater", missing.stdout + missing.stderr)
            self.assertFalse(list(out_dir.glob("taromesh-desktop-*")), "broken package must not be emitted")

            (bin_dir / "taromesh-updater").write_bytes(b"updater")
            ok = run_packager(bin_dir, out_dir)
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)

            zip_path = out_dir / "taromesh-desktop-0.0.0-linux-x86_64.zip"
            run_path = out_dir / "taromesh-desktop-0.0.0-linux-x86_64.run"
            with zipfile.ZipFile(zip_path) as zf:
                info = zf.getinfo("taromesh-updater")
                self.assertTrue(info.external_attr >> 16 & 0o111, "updater must be executable in zip")

            raw = run_path.read_bytes()
            payload_start = raw.index(MARKER) + len(MARKER)
            with tarfile.open(fileobj=io.BytesIO(raw[payload_start:]), mode="r:gz") as tf:
                names = {member.name: member for member in tf.getmembers()}
            updater = next(name for name in names if name.endswith("/bin/taromesh-updater"))
            self.assertTrue(names[updater].isfile())
            self.assertTrue(any(name.endswith("/install.sh") for name in names))


if __name__ == "__main__":
    unittest.main()
