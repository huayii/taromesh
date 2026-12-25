#requires -Version 7.0
<#
.SYNOPSIS
  TaroMesh 一键发布：导出开源树 → 推送 GitHub main → 触发 Release（含 TestFlight）→ Intel macOS 包 → 下载制品。
.DESCRIPTION
  1. 校验版本号一致性、运行发布元数据测试；
  2. 调用 scripts/export-open-source.ps1 生成 dist/open-source（敏感信息扫描失败即中止）；
  3. 在临时克隆里基于 GitHub main 生成发布提交，通过 Git Data API 推送（大包 HTTPS 推送不稳时可重试）；
  4. 触发 release.yml（workflow_dispatch，默认 upload_asc=true）；
  5. 等待 Release 成功后触发 macos.yml 生成 Intel x86_64 公证 DMG；
  6. 可选导入 update-artifacts.json 到更新服务器；
  7. 下载全部 release 制品到 diist/<tag> 并校验 SHA256。
.NOTES
  - GitHub 凭据：-GitHubToken / GITHUB_TOKEN 环境变量 / -TokenFile / .tmp/gh_token.txt；
  - 更新服务器（可选）：-UpdateBaseUrl（或 TAROMESH_UPDATE_BASE_URL）与 -UpdateAdminPassword（或 TAROMESH_UPDATE_ADMIN_PASSWORD）；
  - push main 会自动触发 Deploy Web（Vercel + EdgeOne Pages，需仓库 Secrets VERCEL_TOKEN / EDGEONE_API_TOKEN 有效）。
.EXAMPLE
  pwsh -File scripts/release-push.ps1
.EXAMPLE
  pwsh -File scripts/release-push.ps1 -SkipAsc -SkipIntelMacos -SkipWait
#>
[CmdletBinding()]
param(
    [string]$Repo = 'huayii/taromesh',
    [string]$GitHubToken = '',
    [string]$TokenFile = '',
    [switch]$SkipAsc,
    [switch]$SkipIntelMacos,
    [switch]$SkipWait,
    [switch]$SkipDownload,
    [string]$DownloadDir = 'diist',
    [string]$UpdateBaseUrl = '',
    [string]$UpdateAdminPassword = ''
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location -LiteralPath $root

# ---- 版本号 ---------------------------------------------------------------
$cargoText = Get-Content -LiteralPath 'Cargo.toml' -Raw
$ver = [regex]::Match($cargoText, '(?ms)^\[workspace\.package\]\s*.*?^version\s*=\s*"([^"]+)"').Groups[1].Value
$code = [regex]::Match($cargoText, '(?ms)^\[workspace\.metadata\.taromesh\]\s*.*?^version_code\s*=\s*(\d+)').Groups[1].Value
if (-not $ver -or -not $code) { throw '无法从 Cargo.toml 读取 version / version_code' }
$tag = "v$ver"
Write-Host "== TaroMesh $ver (build $code) 一键发布 ==" -ForegroundColor Cyan

Write-Host '== 校验版本一致性'
node scripts/sync-version.mjs --check
if ($LASTEXITCODE -ne 0) { throw '版本号不一致，请先运行 node scripts/sync-version.mjs' }

Write-Host '== 发布元数据测试'
python -m unittest discover -s scripts/ci -p 'test_*.py'
if ($LASTEXITCODE -ne 0) { throw '发布元数据测试失败' }

Write-Host '== 导出开源发布树（含敏感扫描）'
& pwsh -NoProfile -File scripts/export-open-source.ps1 -Dest dist/open-source -Force
if ($LASTEXITCODE -ne 0) { throw 'export-open-source.ps1 失败（敏感扫描未通过？）' }

# ---- GitHub 凭据 ----------------------------------------------------------
if (-not $GitHubToken -and $env:GITHUB_TOKEN) { $GitHubToken = $env:GITHUB_TOKEN }
if (-not $GitHubToken -and $TokenFile -and (Test-Path -LiteralPath $TokenFile)) { $GitHubToken = (Get-Content -LiteralPath $TokenFile -Raw).Trim() }
if (-not $GitHubToken -and (Test-Path -LiteralPath '.tmp/gh_token.txt')) { $GitHubToken = (Get-Content -LiteralPath '.tmp/gh_token.txt' -Raw).Trim() }
if (-not $GitHubToken) {
    $inp = @('protocol=https', 'host=github.com', '', '') -join "`n"
    $cred = $inp | git credential fill 2>$null
    $GitHubToken = (($cred | Select-String '^password=') -replace '^password=', '').Trim()
}
if (-not $GitHubToken) { throw '未找到 GitHub 凭据（-GitHubToken / GITHUB_TOKEN / -TokenFile / .tmp/gh_token.txt）' }
$ghHeaders = @{ Authorization = "Bearer $GitHubToken"; Accept = 'application/vnd.github+json'; 'User-Agent' = 'taromesh-release' }
$apiBase = "https://api.github.com/repos/$Repo"
function Invoke-GitHub([string]$Path, [string]$Method = 'GET', $Body = $null) {
    $params = @{ Uri = "$apiBase$Path"; Headers = $ghHeaders; Method = $Method; TimeoutSec = 60 }
    if ($null -ne $Body) {
        $params.ContentType = 'application/json'
        $params.Body = ($Body | ConvertTo-Json -Depth 6 -Compress)
    }
    Invoke-RestMethod @params
}
$me = Invoke-RestMethod -Uri 'https://api.github.com/user' -Headers $ghHeaders -TimeoutSec 30
Write-Host "GitHub 账号：$($me.login)"

# ---- 生成并推送公开提交 ---------------------------------------------------
$clone = Join-Path $root '.tmp/public-release'
if (-not (Test-Path -LiteralPath (Join-Path $clone '.git'))) {
    if (Test-Path -LiteralPath $clone) { Remove-Item -LiteralPath $clone -Recurse -Force }
    git init -q $clone
}
$fetched = $false
for ($i = 1; $i -le 4 -and -not $fetched; $i++) {
    git -C $clone fetch -q "https://github.com/$Repo.git" 'main:refs/remotes/release/main' 2>$null
    if ($LASTEXITCODE -eq 0) { $fetched = $true } else { Start-Sleep -Seconds 3 }
}
if (-not $fetched) { throw '无法从 GitHub 拉取 main（网络问题？）' }
$baseSha = (git -C $clone rev-parse 'refs/remotes/release/main').Trim()
git -C $clone checkout -q -B main $baseSha
Get-ChildItem -LiteralPath $clone -Force | Where-Object { $_.Name -ne '.git' } | Remove-Item -Recurse -Force
Get-ChildItem -LiteralPath (Join-Path $root 'dist/open-source') -Force | Copy-Item -Destination $clone -Recurse -Force
git -C $clone add -A
$dirty = git -C $clone status --porcelain
if ($dirty) {
    git -C $clone -c user.name='TaroMesh Release' -c user.email='taromesh-release@users.noreply.github.com' commit -q -m "release: TaroMesh $ver"
    if ($LASTEXITCODE -ne 0) { throw '创建公开发布提交失败' }
}
Write-Host "== 推送公开提交到 $Repo main（base $($baseSha.Substring(0,7))）"
$env:GITHUB_TOKEN = $GitHubToken
$pushOut = node scripts/ci/push-public-release.mjs --clone $clone --repo $Repo --base $baseSha
if ($LASTEXITCODE -ne 0) { throw 'GitHub API 推送失败' }
$pushOut | ForEach-Object { Write-Host $_ }
$newShaLine = $pushOut | Where-Object { $_ -like 'RESULT_SHA=*' } | Select-Object -Last 1
$newSha = ($newShaLine -replace '^RESULT_SHA=', '').Trim()
if (-not $newSha) { throw '未获得推送后的 commit SHA' }

# ---- 触发并等待工作流 -----------------------------------------------------
function Get-LatestRunId([string]$Workflow) {
    $r = Invoke-GitHub "/actions/workflows/$Workflow/runs?per_page=1"
    if ($r.total_count -gt 0 -and $r.workflow_runs.Count -gt 0) { return [long]$r.workflow_runs[0].id }
    return [long]0
}
function Wait-WorkflowRun([string]$Workflow, [long]$AfterId, [int]$TimeoutMinutes) {
    $deadline = (Get-Date).AddMinutes($TimeoutMinutes)
    while ($true) {
        $r = Invoke-GitHub "/actions/workflows/$Workflow/runs?per_page=10&event=workflow_dispatch"
        $run = $r.workflow_runs | Where-Object { [long]$_.id -gt $AfterId } | Sort-Object id | Select-Object -First 1
        if ($run -and $run.status -eq 'completed') { return $run }
        if ((Get-Date) -gt $deadline) { throw "等待 $Workflow 超时（run=$($run.id)）" }
        if ($run) { Write-Host "  [$Workflow] $($run.status) run=$($run.id)" }
        Start-Sleep -Seconds 20
    }
}
function Start-Workflow([string]$Workflow, [hashtable]$Inputs) {
    $before = Get-LatestRunId $Workflow
    Invoke-GitHub "/actions/workflows/$Workflow/dispatches" 'POST' @{ ref = 'main'; inputs = $Inputs } | Out-Null
    return $before
}

Write-Host '== 触发 Release（upload_asc=' + (-not $SkipAsc) + '）'
$releaseBefore = Start-Workflow 'release.yml' @{ tag = $tag; upload_asc = (-not $SkipAsc) }
$releaseRun = $null
if (-not $SkipWait) {
    $releaseRun = Wait-WorkflowRun 'release.yml' $releaseBefore 150
    Write-Host "Release: $($releaseRun.status) / $($releaseRun.conclusion)  $($releaseRun.html_url)"
    if ($releaseRun.conclusion -ne 'success') { throw "Release 工作流未成功：$($releaseRun.conclusion) $($releaseRun.html_url)" }
}
$intelRun = $null
if (-not $SkipWait -and -not $SkipIntelMacos) {
    Write-Host '== 触发 Intel macOS 公证 DMG 构建（macos.yml）'
    $intelBefore = Start-Workflow 'macos.yml' @{ tag = $tag }
    $intelRun = Wait-WorkflowRun 'macos.yml' $intelBefore 90
    Write-Host "macOS x86_64: $($intelRun.status) / $($intelRun.conclusion)  $($intelRun.html_url)"
    if ($intelRun.conclusion -ne 'success') { throw "macos.yml 未成功：$($intelRun.conclusion) $($intelRun.html_url)" }
}

# ---- 下载 release 制品 ----------------------------------------------------
$manifestPath = $null
$releaseDir = Join-Path $root (Join-Path $DownloadDir $tag)
if (-not $SkipWait -and -not $SkipDownload) {
    Write-Host "== 下载 Release 制品到 $releaseDir"
    $release = Invoke-GitHub "/releases/tags/$tag"
    New-Item -ItemType Directory -Force -Path $releaseDir | Out-Null
    foreach ($asset in $release.assets) {
        $dest = Join-Path $releaseDir $asset.name
        if (-not (Test-Path -LiteralPath $dest) -or ((Get-Item -LiteralPath $dest).Length -ne $asset.size)) {
            & curl.exe -fsSL --retry 4 --retry-delay 3 --connect-timeout 30 -o $dest $asset.browser_download_url
            if ($LASTEXITCODE -ne 0) { throw "下载失败: $($asset.name)" }
        }
        if ($asset.digest -and $asset.digest -like 'sha256:*') {
            $actual = (Get-FileHash -LiteralPath $dest -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($actual -ne $asset.digest.Substring(7).ToLowerInvariant()) { throw "SHA256 不匹配: $($asset.name)" }
        }
        Write-Host "  ok $($asset.name) ($($asset.size) bytes)"
    }
    $manifestPath = Join-Path $releaseDir 'update-artifacts.json'
    Write-Host "Release: $($release.html_url)"
}

# ---- 可选：导入官方更新服务器 ---------------------------------------------
if (-not $UpdateBaseUrl -and $env:TAROMESH_UPDATE_BASE_URL) { $UpdateBaseUrl = $env:TAROMESH_UPDATE_BASE_URL }
if (-not $UpdateAdminPassword -and $env:TAROMESH_UPDATE_ADMIN_PASSWORD) { $UpdateAdminPassword = $env:TAROMESH_UPDATE_ADMIN_PASSWORD }
if ($manifestPath -and (Test-Path -LiteralPath $manifestPath) -and $UpdateBaseUrl -and $UpdateAdminPassword) {
    Write-Host "== 导入更新清单到 $UpdateBaseUrl"
    $login = Invoke-RestMethod -Uri "$($UpdateBaseUrl.TrimEnd('/'))/api/v1/auth/login" -Method Post -ContentType 'application/json' `
        -Body (@{ username = 'admin'; password = $UpdateAdminPassword } | ConvertTo-Json) -SkipCertificateCheck -TimeoutSec 30
    $uh = @{ Authorization = "Bearer $($login.token)" }
    $existing = (Invoke-RestMethod -Uri "$($UpdateBaseUrl.TrimEnd('/'))/api/v1/update/artifacts" -Headers $uh -SkipCertificateCheck -TimeoutSec 30).artifacts
    $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
    foreach ($item in $manifest.artifacts) {
        $dup = $existing | Where-Object { $_.platform -eq $item.platform -and $_.arch -eq $item.arch -and $_.version -eq $item.version }
        if ($dup) { Write-Host "  skip $($item.platform)/$($item.arch)/$($item.version) (exists)"; continue }
        Invoke-RestMethod -Uri "$($UpdateBaseUrl.TrimEnd('/'))/api/v1/update/artifacts" -Method Post -Headers $uh -ContentType 'application/json' -Body ($item | ConvertTo-Json -Depth 5 -Compress) -SkipCertificateCheck -TimeoutSec 30 | Out-Null
        Write-Host "  added $($item.platform)/$($item.arch)/$($item.version)"
    }
}

Write-Host ''
Write-Host "== 完成 TaroMesh $ver" -ForegroundColor Green
Write-Host "Actions: https://github.com/$Repo/actions"
Write-Host "Release: https://github.com/$Repo/releases/tag/$tag"
Write-Host "Web 部署: push main 已触发 Deploy Web（Vercel + EdgeOne Pages）"
if ($releaseRun) { Write-Host "Release run: $($releaseRun.html_url)" }
if ($intelRun) { Write-Host "macOS x86_64 run: $($intelRun.html_url)" }