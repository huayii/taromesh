#!/usr/bin/env python3
"""Create a portable-folder zip while preserving Unix executable bits."""
import argparse
import stat
import zipfile
from pathlib import Path


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--source", required=True)
    ap.add_argument("--zip", required=True)
    ap.add_argument("--root", default="")
    ap.add_argument("--unix-modes", action="store_true")
    args = ap.parse_args()
    source = Path(args.source).resolve()
    out = Path(args.zip)
    out.parent.mkdir(parents=True, exist_ok=True)
    if out.exists():
        out.unlink()
    files = sorted(p for p in source.rglob("*") if p.is_file())
    with zipfile.ZipFile(out, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        for path in files:
            local = path.relative_to(source).as_posix()
            arc = f"{args.root}/{local}" if args.root else local
            info = zipfile.ZipInfo.from_file(path, arcname=arc)
            info.compress_type = zipfile.ZIP_DEFLATED
            if args.unix_modes:
                executable = (
                    local.startswith(("bin/", "service/", "sbin/"))
                    or local.endswith((".sh", ".run"))
                    or local in {"client-gui", "taromesh-updater", "ipc-probe"}
                )
                mode = 0o755 if executable else 0o644
                info.create_system = 3  # Unix: unzip honours st_mode in external_attr.
                info.external_attr = (stat.S_IFREG | mode) << 16
            zf.writestr(info, path.read_bytes())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())