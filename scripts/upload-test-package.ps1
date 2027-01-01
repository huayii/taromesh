#requires -Version 7.0
<#
.SYNOPSIS
  上传手动编译的桌面绿色 zip（Windows / Linux 桌面 / macOS）到 bjserver 更新服务和 GitHub Release 供测试。

.DESCRIPTION
  文件按发布格式自动识别平台/架构/版本（也可显式指定）：
    TaroMesh-<版本>-<x64|arm64>.zip                    Windows 自动更新绿色包
    taromesh-desktop-<版本>-linux-<x86_64|aarch64>.zip Linux 桌面自动更新绿色包
    taromesh-macos-<版本>[-<aarch64|x86_64>].zip        macOS 包
  其他文件名请显式传 -Platform/-Arch/-Version。

  默认同时：
    1. 上传到 bjserver 更新服务（删除同平台/架构/版本/渠道旧登记后上传新 zip）；
    2. 上传到 GitHub Release（同名资产先删后传，必要时 -CreateGitHubRelease）。

  凭据只从参数/环境变量/.tmp/gh_token.txt 读取，不写入仓库。

.EXAMPLE
  $env:TAROMESH_UPDATE_ADMIN_PASSWORD = '...'
  pwsh -File scripts/upload-test-package.ps1 -Path dist/windows/TaroMesh-0.1.6-x64.zip
.EXAMPLE
  pwsh -File scripts/upload-test-package.ps1 -Path my-green.zip -Platform windows -Arch x86_64 -Version 0.1.6 -SkipGitHub
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Path,
    [ValidateSet("auto", "windows", "linux", "macos")][string]$Platform = "auto",
    [string]$Arch = "auto",
    [string]$Version = "",
    [int]$VersionCode = 0,
    [string]$Channel = "stable",
    [string]$Notes = "手动编译绿色包测试",
    [string]$MinVersion = "",
    [switch]$Unpublish,
    [string]$UpdateBaseUrl = $(if ($env:TAROMESH_UPDATE_BASE_URL) { $env:TAROMESH_UPDATE_BASE_URL } else { "https://dl.taromesh.com" }),
    [string]$UpdateAdminUser = "admin",
    [string]$UpdateAdminPassword = $env:TAROMESH_UPDATE_ADMIN_PASSWORD,
    [string]$BjserverHost = "bjserver",
    [string]$RemoteArtifactDir = "/home/taromesh/web-server/artifacts/update",
    [switch]$HttpUpload,
    [switch]$SkipBjserver,
    [string]$GitHubRepo = "huayii/taromesh",
    [string]$GitHubToken = $(if ($env:GITHUB_TOKEN) { $env:GITHUB_TOKEN } else { "" }),
    [string]$GitHubTag = "",
    [switch]$CreateGitHubRelease,
    [switch]$SkipGitHub
)
$ErrorActionPreference = "Stop"
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$zip = Get-Item -LiteralPath $Path -ErrorAction Stop
if ($zip.Extension -ne ".zip") { throw "只支持 .zip 绿色程序包：$($zip.FullName)" }

$cargoText = Get-Content -LiteralPath (Join-Path $repoRoot "Cargo.toml") -Raw
$repoVersion = [regex]::Match($cargoText, '(?ms)^\[workspace\.package\]\s*.*?^version\s*=\s*"([^"]+)"').Groups[1].Value
$repoVersionCode = [int][regex]::Match($cargoText, '(?ms)^\[workspace\.metadata\.taromesh\]\s*.*?^version_code\s*=\s*(\d+)').Groups[1].Value
$parsed = $null
$detectedVersion = $null
if ($zip.Name -match '^TaroMesh-(?<ver>\d+\.\d+\.\d+)-(?<arch>x64|arm64)\.zip$') {
    $parsed = @{ Platform = "windows"; Arch = if ($Matches.arch -eq 'x64') { 'x86_64' } else { 'aarch64' } }
    $detectedVersion = $Matches.ver
} elseif ($zip.Name -match '^taromesh-desktop-(?<ver>\d+\.\d+\.\d+)-linux-(?<arch>x86_64|aarch64)\.zip$') {
    $parsed = @{ Platform = "linux"; Arch = $Matches.arch }
    $detectedVersion = $Matches.ver
} elseif ($zip.Name -match '^taromesh-macos-(?<ver>\d+\.\d+\.\d+)(?:-(?<arch>aarch64|x86_64))?\.zip$') {
    $parsed = @{ Platform = "macos"; Arch = if ($Matches.arch) { $Matches.arch } else { 'aarch64' } }
    $detectedVersion = $Matches.ver
}
if (-not $Version) { $Version = if ($detectedVersion) { $detectedVersion } else { $repoVersion } }
if ($VersionCode -le 0) { $VersionCode = if ($Version -eq $repoVersion) { $repoVersionCode } else { $repoVersionCode + 1 } }
	if ($Platform -eq "auto" -or $Arch -eq "auto") {
    if ($Platform -eq "auto" -and $parsed) { $Platform = $parsed.Platform }
    if ($Arch -eq "auto" -and $parsed) { $Arch = $parsed.Arch }
}
if ($Platform -eq "auto" -or $Arch -eq "auto") {
    throw "无法从文件名识别平台/架构：$($zip.Name)。请显式传 -Platform windows|linux|macos -Arch x86_64|aarch64。"
}
if ($Platform -eq "auto") { throw "无法识别平台，请显式传 -Platform。" }
if ($Arch -eq "auto") { throw "无法识别架构，请显式传 -Arch（Windows 为 x86_64/aarch64）。" }
if (-not $GitHubTag) { $GitHubTag = "v$Version" }

# 新服务端按安装形态选择制品；绿色 zip 客户端必须能看到 portable/zip 行，
# macOS 则是 app/app。运行时间基线留空（桌面端不受 OpenWrt runtime 约束）。
$runtime = ""
$installKind = if ($Platform -eq "macos") { "app" } else { "portable" }
$variant = if ($Platform -eq "macos") { "app" } else { "zip" }
$upgradeMode = if ($Platform -eq "macos") { "replace-app" } else { "replace-dir" }

$sha256 = (Get-FileHash -LiteralPath $zip.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
$size = $zip.Length
$published = -not $Unpublish
Write-Host "== 上传测试包 $($zip.Name)"
Write-Host "   $Platform/$Arch $Version (code $VersionCode, channel $Channel)  $([math]::Round($size/1MB,1)) MiB"
Write-Host "   sha256=$sha256"

function Invoke-UpdateApi {
    param([string]$Method, [string]$Uri, [hashtable]$Headers = @{}, $Body = $null, $Form = $null)
    $params = @{ Method = $Method; Uri = $Uri; Headers = $Headers; TimeoutSec = 600; ErrorAction = 'Stop' }
    if ($PSStyle) { $params.SkipCertificateCheck = ("$UpdateBaseUrl".StartsWith('https://')) }
    if ($null -ne $Form) { $params.Form = $Form }
    elseif ($null -ne $Body) { $params.ContentType = 'application/json'; $params.Body = ($Body | ConvertTo-Json -Depth 6 -Compress) }
    Invoke-RestMethod @params
}

if (-not $SkipBjserver) {
    $base = $UpdateBaseUrl.TrimEnd('/')
    if (-not $UpdateAdminPassword) {
        $secure = Read-Host "bjserver 更新服务管理员密码 ($UpdateAdminUser)" -AsSecureString
        $UpdateAdminPassword = [System.Net.NetworkCredential]::new('', $secure).Password
    }
    Write-Host "== 上传到 bjserver ($base)"
    $login = Invoke-UpdateApi -Method POST -Uri "$base/api/v1/auth/login" -Body @{ username = $UpdateAdminUser; password = $UpdateAdminPassword }
    $headers = @{ Authorization = "Bearer $($login.token)" }
    $existing = (Invoke-UpdateApi -Method GET -Uri "$base/api/v1/update/artifacts" -Headers $headers).artifacts
    foreach ($row in @($existing)) {
        if ($null -eq $row) { continue }
        if ($row.platform -eq $Platform -and $row.arch -eq $Arch -and $row.version -eq $Version -and $row.channel -eq $Channel `
            -and ([string]$row.runtime) -eq $runtime -and ([string]$row.install_kind) -eq $installKind `
            -and ([string]$row.variant) -eq $variant) {
            Write-Host "   删除旧登记 id=$($row.id) $($row.platform)/$($row.arch)/$($row.version)"
            Invoke-UpdateApi -Method DELETE -Uri "$base/api/v1/update/artifacts/$($row.id)" -Headers $headers | Out-Null
        }
    }
    $rel = "$Platform/$(if ($Arch) { $Arch } else { 'universal' })/$Version/$($sha256.Substring(0,16))-$($zip.Name)"
    if ($HttpUpload) {
        $form = @{
            platform = $Platform; arch = $Arch; version = $Version; version_code = "$VersionCode";
            runtime = $runtime; install_kind = $installKind; variant = $variant; upgrade_mode = $upgradeMode;
            channel = $Channel; notes = $Notes; min_version = $MinVersion;
            published = $(if ($published) { 'true' } else { 'false' });
            file = $zip
        }
        $uploaded = Invoke-UpdateApi -Method POST -Uri "$base/api/v1/update/upload" -Headers $headers -Form $form
    } else {
        $remoteDir = "$RemoteArtifactDir/$Platform/$(if ($Arch) { $Arch } else { 'universal' })/$Version"
        & ssh -o BatchMode=yes $BjserverHost "mkdir -p '$remoteDir'"
        if ($LASTEXITCODE -ne 0) { throw "创建 bjserver 制品目录失败：$remoteDir" }
        & scp -q -o BatchMode=yes $zip.FullName "${BjserverHost}:$RemoteArtifactDir/$rel"
        if ($LASTEXITCODE -ne 0) { throw "scp 上传 zip 到 bjserver 失败" }
        $body = @{
            platform = $Platform; arch = $Arch; channel = $Channel; version = $Version; version_code = $VersionCode;
            runtime = $runtime; install_kind = $installKind; variant = $variant; upgrade_mode = $upgradeMode;
            url_type = "local"; file_name = $rel; url = ""; sha256 = $sha256; size = $size;
            notes = $Notes; min_version = $MinVersion; published = $published
        }
        $uploaded = Invoke-UpdateApi -Method POST -Uri "$base/api/v1/update/artifacts" -Headers $headers -Body $body
    }
    $uploadedId = if ($uploaded.artifact.id) { $uploaded.artifact.id } elseif ($uploaded.id) { $uploaded.id } else { '?' }
    Write-Host "   已上传 id=$uploadedId file=$rel sha=$sha256"
    $check = Invoke-UpdateApi -Method GET -Uri "$base/api/v1/update/check?platform=$Platform&arch=$Arch&channel=$Channel&current_version=0.0.0&runtime=$runtime&install_kind=$installKind&variant=$variant"
    Write-Host "   check => latest=$($check.latest_version) type=$($check.url_type) url=$($check.url) sha=$($check.sha256)"
    if ($check.update_available -and $check.latest_version -eq $Version -and $check.sha256 -and $check.sha256 -ne $sha256) {
        throw "上传后 check 返回的 sha256 与本地文件不一致"
    }
}

if (-not $SkipGitHub) {
    if (-not $GitHubToken) {
        $tokenFile = Join-Path $repoRoot ".tmp/gh_token.txt"
        if (Test-Path -LiteralPath $tokenFile) { $GitHubToken = (Get-Content -LiteralPath $tokenFile -Raw).Trim() }
    }
    if (-not $GitHubToken) { throw "缺少 GitHub Token：传 -GitHubToken、设置 GITHUB_TOKEN 或放到 .tmp/gh_token.txt（不入库）。" }
    $ghHeaders = @{ Authorization = "Bearer $GitHubToken"; Accept = 'application/vnd.github+json'; 'User-Agent' = 'taromesh-manual-upload' }
    $api = "https://api.github.com/repos/$GitHubRepo"
    Write-Host "== 上传到 GitHub $GitHubRepo release $GitHubTag"
    $release = $null
    try {
        $release = Invoke-RestMethod -Uri "$api/releases/tags/$GitHubTag" -Headers $ghHeaders -TimeoutSec 60
    } catch {
        if (-not $CreateGitHubRelease) { throw "Release $GitHubTag 不存在；如需创建测试 Release 请加 -CreateGitHubRelease。" }
        $release = Invoke-RestMethod -Uri "$api/releases" -Method Post -Headers $ghHeaders -ContentType 'application/json' -Body (@{
            tag_name = $GitHubTag; name = "TaroMesh $Version 手动测试包"; draft = $false; prerelease = $true;
            body = "手动编译测试包上传（$Platform/$Arch $Version）。"
        } | ConvertTo-Json -Compress) -TimeoutSec 60
    }
    $assets = Invoke-RestMethod -Uri "$api/releases/$($release.id)/assets?per_page=100" -Headers $ghHeaders -TimeoutSec 60
    foreach ($asset in @($assets)) {
        if ($asset -and $asset.name -eq $zip.Name) {
            Write-Host "   删除旧资产 $($asset.name) id=$($asset.id)"
            Invoke-RestMethod -Uri "$api/releases/assets/$($asset.id)" -Method Delete -Headers $ghHeaders -TimeoutSec 60 | Out-Null
            Start-Sleep -Milliseconds 500
        }
    }
    $uploadBase = ($release.upload_url -replace '\{.*$', '')
    $uri = "${uploadBase}?name=$([uri]::EscapeDataString($zip.Name))"
    $asset = Invoke-RestMethod -Uri $uri -Method Post -Headers $ghHeaders -ContentType 'application/octet-stream' -InFile $zip.FullName -TimeoutSec 900
    Write-Host "   已上传资产 $($asset.name) size=$($asset.size) state=$($asset.state)"
    Write-Host "   $($asset.browser_download_url)"
}

Write-Host ''
Write-Host "上传完成：$($zip.Name)" -ForegroundColor Green
