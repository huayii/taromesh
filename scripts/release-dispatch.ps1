#requires -Version 7.0
<#
.SYNOPSIS
  触发 GitHub Actions 全平台发布构建（Windows/Linux/macOS/Android/OpenWrt/iOS）。

.DESCRIPTION
  通过 GitHub API dispatch release.yml 工作流，避免本地 git push 网络抖动。
  产物自动汇总到 GitHub Release（SHA256SUMS + update-artifacts.json）。

  前置（一次性配置，存于 GitHub Actions secrets，均不落盘）：
    APPLE_TEAM_ID                        Apple Developer Team ID
    ASC_KEY_ID / ASC_ISSUER_ID / ASC_PRIVATE_KEY
              App Store Connect API Key（团队密钥，角色必须 Admin ——
              Developer/App Manager 权限不够，导出阶段会报 Cloud signing
              permission error；生成后 .p8 只能下载一次）
    IOS_SIGNAL_URL                       TestFlight 包内置信令地址
    ANDROID_KEYSTORE_PROPERTIES / ANDROID_KEYSTORE_JKS(base64)
                                         Android 正式签名（jks 内容需 base64）
    MACOS_CERT_P12(base64) / MACOS_CERT_PASSWORD
              Developer ID Application 证书（钥匙串 GUI 导出 .p12，含私钥）
    MACOS_NE_PROFILE(base64) / MACOS_APP_PROFILE(base64)
              macOS Developer ID 分发 profile（App + NE 两个）
    NOTARY_APPLE_ID / NOTARY_APP_PASSWORD   公证用 App 专用密码

  iOS 注意：Apple 限制 Development 证书数量；CI 每次运行都会用
  -allowProvisioningUpdates 创建一张。工作流里内置了「撤销 Created via
  API 的 Development 证书」步骤（走 api.appstoreconnect.apple.com）；
  手动清理可用 scripts/asc-manage-certs.ps1 -RevokeStale。

.EXAMPLE
  pwsh -File scripts/release-dispatch.ps1 -Tag v0.1.4
  pwsh -File scripts/release-dispatch.ps1 -Tag v0.1.4 -UploadAsc
#>
[CmdletBinding()]
param(
    [string]$Tag = "v0.1.4",
    [switch]$UploadAsc,
    [string]$Repo = "huayii/taromesh",
    # 也可以直接给 token（CI 场景）；默认从 Windows 凭据管理器读取。
    [string]$GitHubToken = ""
)

$ErrorActionPreference = "Stop"

if (-not $GitHubToken) {
    $credInput = "protocol=https`nhost=github.com`n`n"
    $cred = $credInput | git credential fill 2>$null
    $GitHubToken = (($cred | Select-String "^password=") -replace "^password=", "").Trim()
}
if (-not $GitHubToken) { throw "未找到 GitHub 凭据（git credential fill 为空，也没有 -GitHubToken）" }

$body = @{
    ref = "main"
    inputs = @{ tag = $Tag; upload_asc = [bool]$UploadAsc }
} | ConvertTo-Json

Write-Host "触发 release.yml（tag=$Tag upload_asc=$([bool]$UploadAsc)）..."
$headers = @{
    Authorization = "Bearer $GitHubToken"
    Accept = "application/vnd.github+json"
    "User-Agent" = "taromesh-release-dispatch"
}
try {
    Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/actions/workflows/release.yml/dispatches" `
        -Method POST -Headers $headers -ContentType "application/json" -Body $body -TimeoutSec 30 | Out-Null
} catch {
    throw "dispatch 失败：$($_.Exception.Message)"
}
Write-Host "已触发。查看：https://github.com/$Repo/actions" -ForegroundColor Green
Write-Host "构建完成后产物在 Releases/$Tag（SHA256SUMS 与 update-artifacts.json 自动生成）。"
