#!/usr/bin/env python3
"""App Store Connect 证书管理（由 asc-manage-certs.ps1 调用，参数走环境变量）。

环境变量：
  ASC_P8        .p8 私钥文件路径（App Store Connect API Key）
  ASC_KEY_ID    API Key ID
  ASC_ISSUER_ID API Key Issuer ID
  ASC_REVOKE    "true" 时撤销所有「Created via API」的 Development 证书

注意：正确域名是 api.appstoreconnect.apple.com（api.apple.com 不是 ASC
API 地址且部分网络不可达）。JWT 为 ES256，.p8 直接可被 cryptography 加载。
"""
import json, os, sys, time, urllib.request

sys.stdout.reconfigure(encoding="utf-8", errors="replace")
try:
    import jwt
    from cryptography.hazmat.primitives.serialization import load_pem_private_key
except ImportError:
    sys.exit("缺少依赖：pip install pyjwt cryptography")

key_id = os.environ["ASC_KEY_ID"]
issuer = os.environ["ASC_ISSUER_ID"]
p8_path = os.environ["ASC_P8"]
revoke = os.environ.get("ASC_REVOKE", "false").lower() == "true"

private_key = load_pem_private_key(open(p8_path, "rb").read(), password=None)

def token():
    payload = {"iss": issuer, "iat": int(time.time()),
               "exp": int(time.time()) + 1200, "aud": "appstoreconnect-v1"}
    return jwt.encode(payload, private_key, algorithm="ES256",
                      headers={"kid": key_id})

def api(url, method="GET"):
    req = urllib.request.Request(url,
        headers={"Authorization": "Bearer " + token(),
                 "Accept": "application/json"}, method=method)
    with urllib.request.urlopen(req, timeout=30) as r:
        b = r.read()
        return json.loads(b) if b else {}

d = api("https://api.appstoreconnect.apple.com/v1/certificates?limit=100")
data = d.get("data", [])
print("certificates total:", len(data))
for c in data:
    a = c["attributes"]
    print("  ", c["id"], "|", a["certificateType"], "|", a["name"], "|", a["expirationDate"])

stale = [c for c in data
         if c["attributes"]["certificateType"] == "DEVELOPMENT"
         and "Created via API" in c["attributes"]["name"]]
print("stale API-created development certs:", len(stale))

if revoke and stale:
    for c in stale:
        req = urllib.request.Request(
            "https://api.appstoreconnect.apple.com/v1/certificates/" + c["id"],
            method="DELETE",
            headers={"Authorization": "Bearer " + token(),
                     "Accept": "application/json"})
        with urllib.request.urlopen(req, timeout=30) as r:
            print("  revoked", c["id"], "-> HTTP", r.status)
    print("slots freed")
