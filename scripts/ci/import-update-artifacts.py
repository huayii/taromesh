#!/usr/bin/env python3
"""Import update-artifacts.json into a running TaroMesh web-server.

    python scripts/ci/import-update-artifacts.py \
      --manifest update-artifacts.json \
      --base-url https://web.example.com:7080 \
      --token <admin-session-token>

The web-server must be reachable and the token must belong to an admin account.
Existing (platform, arch, runtime, install_kind, variant, channel, version) rows
are skipped (duplicate response).

This script only registers metadata: entries keep their manifest `url_type`
(usually `external` GitHub URLs) and no binary is copied to the web-server.
To upload locally downloaded release files and register them as `local`
updates, use `scripts/upload-update-artifacts.py`.
"""
from __future__ import annotations

import argparse
import json
import sys
import urllib.error
import urllib.request


def post(base: str, token: str, payload: dict) -> tuple[int, str]:
    req = urllib.request.Request(
        f"{base.rstrip('/')}/api/v1/update/artifacts",
        data=json.dumps(payload).encode("utf-8"),
        method="POST",
        headers={
            "Content-Type": "application/json",
            "Authorization": f"Bearer {token}",
        },
    )
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            return resp.status, resp.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as exc:
        return exc.code, exc.read().decode("utf-8", "replace")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--manifest", required=True)
    ap.add_argument("--base-url", required=True)
    ap.add_argument("--token", required=True)
    args = ap.parse_args()

    data = json.loads(open(args.manifest, encoding="utf-8").read())
    artifacts = data.get("artifacts", data if isinstance(data, list) else [])
    if not artifacts:
        print("no artifacts in manifest", file=sys.stderr)
        return 1

    failed = 0
    for item in artifacts:
        status, body = post(args.base_url, args.token, item)
        label = "/".join(
            str(part or "-")
            for part in (
                item.get("platform"),
                item.get("arch"),
                item.get("runtime"),
                item.get("install_kind"),
                item.get("variant"),
                item.get("version"),
            )
        )
        if status in (200, 201):
            print(f"OK   {label}")
        elif status in (400, 409) and "already exists" in body.lower():
            print(f"SKIP {label} (already registered)")
        else:
            failed += 1
            print(f"FAIL {label} -> {status}: {body[:300]}", file=sys.stderr)
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
