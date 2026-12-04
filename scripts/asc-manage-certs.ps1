#requires -Version 7.0
<#
.SYNOPSIS
  管理 App Store Connect 证书：列出 / 撤销 CI 残留的 Development 证书。

.DESCRIPTION
  Apple 限制 iOS Development 证书数量（个人账号 2 张）。CI 每次用
  -allowProvisioningUpdates 归档都会创建一张，累计触顶后 Archive 报
  "maximum number of certificates"。本脚本通过 ASC API 清理。

  关键点：正确的 API 域名是 api.appstoreconnect.apple.com（不是
  api.apple.com——那个域名部分网络不可达，且不是 ASC API 地址）。
  JWT 用 ES256 + .p8 签名（pyjwt，需 pip install pyjwt cryptography）。

.EXAMPLE
  pwsh -File scripts/asc-manage-certs.ps1 -List
  pwsh -File scripts/asc-manage-certs.ps1 -RevokeStale   # 只删 CI 创建的
  pwsh -File scripts/asc-manage-certs.ps1 -List -P8Path D:\keys\AuthKey_XXXX.p8
#>
[CmdletBinding()]
param(
    [string]$PythonPath = "python",
    [switch]$List,
    [switch]$RevokeStale,
    [string]$P8Path = ".tmp/AuthKey_F8GPBCX2YK.p8",
    [string]$KeyId = "F8GPBCX2YK",
    [string]$IssuerId = "cd6c3909-459a-43be-8217-ab43df1ba445"
)

$ErrorActionPreference = "Stop"
if (-not $List -and -not $RevokeStale) { $List = $true }

$p8Full = (Resolve-Path $P8Path).Path
$repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

# python 逻辑在 scripts/asc-manage-certs.py（参数经环境变量传递，避免引号嵌套）。
$env:ASC_P8 = $p8Full
$env:ASC_KEY_ID = $KeyId
$env:ASC_ISSUER_ID = $IssuerId
$env:ASC_REVOKE = "$([bool]$RevokeStale)".ToLower()
& $PythonPath (Join-Path $PSScriptRoot "asc-manage-certs.py")
if ($LASTEXITCODE -ne 0) { throw "ASC API 调用失败" }
