#!/usr/bin/env python3
"""Upload locally downloaded release artifacts to TaroMesh web-server and register them as local updates.

Usage:
    $env:TAROMESH_UPDATE_ADMIN_PASSWORD = "..."
    python scripts/upload-update-artifacts.py diist/v0.1.9

The argument may be a release directory containing `update-artifacts.json` + all asset
files, or the `update-artifacts.json` path itself. For every artifact in the manifest:
  1. verify the local file exists, size and SHA-256 match the manifest;
  2. skip when the server already has the identical published local row (unless --force);
  3. copy the file to bjserver over SSH/scp into
     `<remote-dir>/<platform>/<arch|universal>/<version>/<sha16>-<file>`
     and register it through the web-server API as a local update row
     (replacing rows with the same platform/arch/channel/version);
  4. verify the registered metadata and that `/api/v1/update/check` returns url_type=local.

Files are transferred with scp rather than the HTTP upload endpoint because the web-server
route currently enforces axum's default ~2MB request body limit.
"""
from __future__ import annotations

import argparse
import getpass
import hashlib
import json
import os
import shlex
import shutil
import ssl
import subprocess
import sys
import urllib.error
import urllib.parse
import urllib.request
import uuid
from pathlib import Path


class ApiError(RuntimeError):
    def __init__(self, status: int, body: str):
        super().__init__(f"HTTP {status}: {body[:500]}")
        self.status = status
        self.body = body


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def load_items(target: str) -> tuple[Path, list[dict]]:
    """Read manifest, validate every local asset up front, return (assets_dir, items)."""
    path = Path(target)
    if path.is_dir():
        assets_dir = path
        manifest_path = path / "update-artifacts.json"
    else:
        manifest_path = path
        assets_dir = path.parent
    if not manifest_path.is_file():
        raise FileNotFoundError(f"找不到更新清单：{manifest_path}")
    data = json.loads(manifest_path.read_text(encoding="utf-8-sig"))
    raw_items = data.get("artifacts", data if isinstance(data, list) else [])
    if not raw_items:
        raise ValueError(f"清单中没有 artifacts：{manifest_path}")

    assets_root = assets_dir.resolve()
    items: list[dict] = []
    for raw in raw_items:
        platform = str(raw.get("platform", "")).strip().lower()
        if not platform:
            raise ValueError("清单条目缺少 platform")
        version = str(raw.get("version", "")).strip()
        if not version:
            raise ValueError("清单条目缺少 version")
        runtime = str(raw.get("runtime", "")).strip().lower()
        install_kind = str(raw.get("install_kind", "")).strip().lower()
        variant = str(raw.get("variant", "")).strip().lower()
        upgrade_mode = str(raw.get("upgrade_mode", "")).strip().lower()
        if upgrade_mode == "store-link" or variant == "link":
            # Link-only rows (iOS store/download page) have no local file to upload.
            continue
        file_name = str(raw.get("file_name", "")).strip()
        if not file_name:
            raise ValueError(f"{platform}/{version} 缺少 file_name")
        local_path = (assets_dir / file_name).resolve()
        try:
            local_path.relative_to(assets_root)
        except ValueError:
            raise ValueError(f"file_name 越出制品目录：{file_name}") from None
        if not local_path.is_file():
            raise FileNotFoundError(f"缺少本地制品：{local_path}")
        expected_sha = str(raw.get("sha256", "")).strip().lower()
        if not expected_sha:
            raise ValueError(f"{file_name} 缺少 sha256")
        actual_sha = sha256_file(local_path)
        actual_size = local_path.stat().st_size
        if actual_sha != expected_sha:
            raise ValueError(f"{file_name} SHA-256 不一致：本地 {actual_sha} != 清单 {expected_sha}")
        expected_size = int(raw.get("size") or 0)
        if expected_size and expected_size != actual_size:
            raise ValueError(f"{file_name} 大小不一致：本地 {actual_size} != 清单 {expected_size}")
        items.append(
            {
                "platform": platform,
                "arch": str(raw.get("arch", "")).strip(),
                "runtime": runtime,
                "install_kind": install_kind,
                "variant": variant,
                "upgrade_mode": upgrade_mode,
                "channel": str(raw.get("channel") or "stable").strip(),
                "version": version,
                "version_code": int(raw.get("version_code") or 0),
                "notes": str(raw.get("notes") or ""),
                "min_version": str(raw.get("min_version") or ""),
                "published": bool(raw.get("published", True)),
                "sha256": actual_sha,
                "size": actual_size,
                "file_name": file_name,
                "local_path": local_path,
            }
        )
    return assets_dir, items


def same_key(row: dict, item: dict) -> bool:
    return (
        str(row.get("platform", "")).strip().lower() == item["platform"]
        and str(row.get("arch", "")).strip().lower() == item["arch"].strip().lower()
        and str(row.get("channel", "")).strip().lower() == item["channel"].lower()
        and str(row.get("version", "")).strip() == item["version"]
        and str(row.get("runtime", "")).strip().lower() == str(item.get("runtime", "")).lower()
        and str(row.get("install_kind", "")).strip().lower()
        == str(item.get("install_kind", "")).lower()
        and str(row.get("variant", "")).strip().lower() == str(item.get("variant", "")).lower()
    )


def same_local(row: dict, item: dict) -> bool:
    try:
        version_code = int(row.get("version_code") or 0)
        size = int(row.get("size") or 0)
    except (TypeError, ValueError):
        return False
    return (
        row.get("url_type") == "local"
        and str(row.get("sha256", "")).lower() == item["sha256"]
        and size == item["size"]
        and version_code == item["version_code"]
        and str(row.get("notes") or "") == item["notes"]
        and str(row.get("min_version") or "") == item["min_version"]
        and bool(row.get("published")) == item["published"]
        and str(row.get("runtime", "")).strip().lower()
        == str(item.get("runtime", "")).lower()
        and str(row.get("install_kind", "")).strip().lower()
        == str(item.get("install_kind", "")).lower()
        and str(row.get("variant", "")).strip().lower()
        == str(item.get("variant", "")).lower()
        and str(row.get("upgrade_mode", "")).strip().lower()
        == str(item.get("upgrade_mode", "")).lower()
    )


def remote_rel_path(item: dict) -> str:
    arch_dir = item["arch"] or "universal"
    return f"{item['platform']}/{arch_dir}/{item['version']}/{item['sha256'][:16]}-{item['file_name']}"


def label(item: dict) -> str:
    parts = [
        item["platform"],
        item["arch"] or "-",
        item.get("runtime") or "-",
        item.get("install_kind") or "-",
        item.get("variant") or "-",
        item["version"],
    ]
    return "/".join(parts)


def api_json(
    base_url: str,
    ctx: ssl.SSLContext,
    method: str,
    path: str,
    *,
    token: str | None = None,
    body: dict | None = None,
    timeout: int = 60,
) -> tuple[int, dict]:
    data = json.dumps(body).encode("utf-8") if body is not None else None
    headers = {"Accept": "application/json"}
    if body is not None:
        headers["Content-Type"] = "application/json"
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(
        base_url.rstrip("/") + path, data=data, method=method, headers=headers
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout, context=ctx) as resp:
            raw = resp.read().decode("utf-8", "replace")
            return resp.status, (json.loads(raw) if raw else {})
    except urllib.error.HTTPError as exc:
        raise ApiError(exc.code, exc.read().decode("utf-8", "replace")) from None
    except urllib.error.URLError as exc:
        raise RuntimeError(f"请求失败：{base_url}{path} -> {exc.reason}") from None


def run_cmd(args: list[str], timeout: int = 900) -> str:
    proc = subprocess.run(args, capture_output=True, text=True, timeout=timeout)
    if proc.returncode != 0:
        detail = (proc.stderr or proc.stdout or "").strip()
        raise RuntimeError(f"命令失败（{proc.returncode}）：{' '.join(args[:2])} -> {detail}")
    return proc.stdout


def remote_expr(remote_dir: str, rel: str) -> str:
    """Shell expression for remote_dir/rel, expanding a leading ~ to $HOME."""
    if remote_dir == "~":
        return f'"$HOME"/{shlex.quote(rel)}'
    if remote_dir.startswith("~/"):
        return f'"$HOME"/{shlex.quote(remote_dir[2:].rstrip("/") + "/" + rel)}'
    if remote_dir.startswith("/"):
        return shlex.quote(remote_dir.rstrip("/") + "/" + rel)
    return f'"$HOME"/{shlex.quote(remote_dir.rstrip("/") + "/" + rel)}'


def ssh_run(host: str, command: str, timeout: int = 900) -> str:
    return run_cmd(
        ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=15", host, command],
        timeout=timeout,
    )


def scp_upload(host: str, local_path: Path, remote_dir: str, rel: str, timeout: int = 900) -> None:
    dest_dir = remote_dir.rstrip("/")
    run_cmd(
        ["scp", "-q", "-o", "BatchMode=yes", "-o", "ConnectTimeout=15", str(local_path),
         f"{host}:{dest_dir}/{rel}"],
        timeout=timeout,
    )


def upload_to_server(host: str, remote_dir: str, item: dict) -> str:
    """Copy local file to remote temp path, verify SHA-256, return remote rel path."""
    rel = remote_rel_path(item)
    parent = os.path.dirname(rel)
    tmp_rel = f"{rel}.tmp-{uuid.uuid4().hex[:8]}"
    parent_expr = remote_expr(remote_dir, parent)
    tmp_expr = remote_expr(remote_dir, tmp_rel)
    ssh_run(host, f"mkdir -p {parent_expr}")
    try:
        scp_upload(host, item["local_path"], remote_dir, tmp_rel)
        actual = ssh_run(host, f"sha256sum {tmp_expr} | cut -d' ' -f1").strip().lower()
        if actual != item["sha256"]:
            raise RuntimeError(f"远端 SHA-256 不一致：{actual} != {item['sha256']}")
    except Exception:
        try:
            ssh_run(host, f"rm -f {tmp_expr}")
        except Exception:
            pass
        raise
    return tmp_rel


def download_sha256(url: str, ctx: ssl.SSLContext) -> tuple[str, int]:
    req = urllib.request.Request(url)
    h = hashlib.sha256()
    size = 0
    with urllib.request.urlopen(req, timeout=600, context=ctx) as resp:
        while True:
            chunk = resp.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
            size += len(chunk)
    return h.hexdigest(), size


def main() -> int:
    ap = argparse.ArgumentParser(description="上传本地更新制品到 TaroMesh web-server 并登记为 local")
    ap.add_argument("target", help="包含 update-artifacts.json 与制品文件的目录，或清单 JSON 路径")
    ap.add_argument(
        "--base-url",
        default=os.environ.get("TAROMESH_UPDATE_BASE_URL") or "https://dl.taromesh.com",
        help="web-server 地址（默认 https://dl.taromesh.com 或 TAROMESH_UPDATE_BASE_URL）",
    )
    ap.add_argument("--user", default="admin", help="管理员账号（默认 admin）")
    ap.add_argument(
        "--password",
        default=os.environ.get("TAROMESH_UPDATE_ADMIN_PASSWORD", ""),
        help="管理员密码（默认读 TAROMESH_UPDATE_ADMIN_PASSWORD，否则交互输入）",
    )
    ap.add_argument("--ssh-host", default="bjserver", help="用于 scp 上传二进制的主机别名（默认 bjserver）")
    ap.add_argument(
        "--remote-dir",
        default="web-server/artifacts/update",
        help="远端制品根目录（默认 web-server/artifacts/update，相对 SSH 用户 home）",
    )
    ap.add_argument("--force", action="store_true", help="已登记且 SHA 一致时也强制重新上传")
    ap.add_argument("--dry-run", action="store_true", help="只校验本地文件并打印计划，不访问服务器")
    ap.add_argument("--verify-download", action="store_true", help="上传后从返回的 URL 完整下载并校验 SHA-256")
    ap.add_argument("--insecure", action="store_true", help="跳过 TLS 证书校验（仅内部自签证书调试用）")
    args = ap.parse_args()

    for tool in ("ssh", "scp"):
        if not shutil.which(tool):
            print(f"错误：缺少命令 {tool}", file=sys.stderr)
            return 1

    try:
        assets_dir, items = load_items(args.target)
    except Exception as exc:
        print(f"错误：{exc}", file=sys.stderr)
        return 1
    print(f"清单目录：{assets_dir}，共 {len(items)} 个更新制品")
    if args.dry_run:
        for item in items:
            rel = remote_rel_path(item)
            print(
                f"  [dry-run] {label(item)} {item['file_name']} ({item['size']} bytes, "
                f"sha={item['sha256'][:16]}...) -> {args.ssh_host}:{args.remote_dir.rstrip('/')}/{rel}"
            )
        return 0

    password = args.password
    if not password:
        password = getpass.getpass(f"web-server 管理员密码（{args.user}）: ")
    if not password:
        print("错误：缺少管理员密码", file=sys.stderr)
        return 1

    base_url = args.base_url.rstrip("/")
    ctx = ssl._create_unverified_context() if args.insecure else ssl.create_default_context()

    try:
        _, login = api_json(
            base_url, ctx, "POST", "/api/v1/auth/login",
            body={"username": args.user, "password": password},
        )
        token = login.get("token")
        if not token:
            raise RuntimeError(f"登录响应缺少 token：{login}")
        rows = api_json(base_url, ctx, "GET", "/api/v1/update/artifacts", token=token)[1].get("artifacts", [])
    except Exception as exc:
        print(f"错误：{exc}", file=sys.stderr)
        return 1

    uploaded = skipped = failed = 0
    for item in items:
        tag = label(item)
        rel = remote_rel_path(item)
        existing = [r for r in rows if same_key(r, item)]
        if len(existing) == 1 and same_local(existing[0], item) and not args.force:
            print(f"SKIP {tag}（已是 local，sha256={item['sha256'][:16]}...）")
            skipped += 1
            continue
        tmp_rel = None
        try:
            tmp_rel = upload_to_server(args.ssh_host, args.remote_dir, item)
            for row in existing:
                api_json(base_url, ctx, "DELETE", f"/api/v1/update/artifacts/{row['id']}", token=token)
                print(f"  {tag}: 删除旧登记 id={row['id']} ({row.get('url_type')})")
            final_expr = remote_expr(args.remote_dir, rel)
            tmp_expr = remote_expr(args.remote_dir, tmp_rel)
            ssh_run(args.ssh_host, f"mv -f {tmp_expr} {final_expr}")
            tmp_rel = None
            payload = {
                "platform": item["platform"],
                "arch": item["arch"],
                "runtime": item["runtime"],
                "install_kind": item["install_kind"],
                "variant": item["variant"],
                "upgrade_mode": item["upgrade_mode"],
                "channel": item["channel"],
                "version": item["version"],
                "version_code": item["version_code"],
                "url_type": "local",
                "file_name": rel,
                "url": "",
                "sha256": item["sha256"],
                "size": item["size"],
                "notes": item["notes"],
                "min_version": item["min_version"],
                "published": item["published"],
            }
            result = api_json(base_url, ctx, "POST", "/api/v1/update/artifacts", token=token, body=payload)[1]
            new_id = result.get("id", "?")
            print(f"OK   {tag} id={new_id} file={rel} ({item['size']} bytes, sha={item['sha256'][:16]}...)")
            uploaded += 1
            rows = [r for r in rows if not same_key(r, item)]
        except Exception as exc:
            print(f"FAIL {tag} -> {exc}", file=sys.stderr)
            failed += 1
            if tmp_rel:
                try:
                    ssh_run(args.ssh_host, f"rm -f {remote_expr(args.remote_dir, tmp_rel)}")
                except Exception:
                    pass

    # 重新拉取登记表并校验
    verify_failed = 0
    try:
        rows = api_json(base_url, ctx, "GET", "/api/v1/update/artifacts", token=token)[1].get("artifacts", [])
        for item in items:
            tag = label(item)
            matched = [r for r in rows if same_key(r, item) and same_local(r, item)]
            if not matched:
                print(f"VERIFY FAIL {tag}：登记表缺少匹配的 local 记录或字段不一致", file=sys.stderr)
                verify_failed += 1
                continue
            query = urllib.parse.urlencode(
                {
                    "platform": item["platform"],
                    "arch": item["arch"],
                    "runtime": item["runtime"],
                    "install_kind": item["install_kind"],
                    "variant": item["variant"],
                    "channel": item["channel"],
                    "current_version": "0.0.0",
                }
            )
            if not item["published"]:
                print(f"VERIFY OK {tag}（未发布，跳过 check 覆盖断言）")
                continue
            _, check = api_json(base_url, ctx, "GET", f"/api/v1/update/check?{query}")
            if check.get("latest_version") == item["version"]:
                url = str(check.get("url") or "")
                if (
                    check.get("url_type") != "local"
                    or not url
                    or check.get("sha256") != item["sha256"]
                ):
                    print(f"VERIFY FAIL {tag}：check 返回异常 {json.dumps(check, ensure_ascii=False)}", file=sys.stderr)
                    verify_failed += 1
                    continue
                if args.verify_download:
                    digest, size = download_sha256(url, ctx)
                    if digest != item["sha256"] or size != item["size"]:
                        print(f"VERIFY FAIL {tag}：下载内容不一致 size={size} sha={digest}", file=sys.stderr)
                        verify_failed += 1
                        continue
                    print(f"VERIFY OK {tag} 下载 sha256 一致 url={url}")
            else:
                print(f"VERIFY OK {tag}（线上最新为 {check.get('latest_version')}，跳过 check 覆盖断言）")
    except Exception as exc:
        print(f"错误：校验失败 -> {exc}", file=sys.stderr)
        return 1

    print(f"\n完成：上传 {uploaded}，跳过 {skipped}，失败 {failed}，校验失败 {verify_failed}")
    return 1 if (failed or verify_failed) else 0


if __name__ == "__main__":
    raise SystemExit(main())
