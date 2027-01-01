#requires -Version 7.0
<#
.SYNOPSIS
  单独把 taromesh-web 推送到 GitHub main，并触发 Deploy Web 部署到 Vercel + 腾讯云 EdgeOne Pages。

.DESCRIPTION
  流程：
    1. 用 scripts/export-open-source.ps1 导出已脱敏的公开树（含敏感信息扫描）；
    2. 通过 GitHub Git Data API 只推送 taromesh-web/ 的变更（不依赖 git clone/fetch）；
    3. 提交只包含 taromesh-web 变更，不触发版本发布；
    4. 等待 push 自动触发的 Deploy Web（Vercel + EdgeOne Pages）工作流成功；
       若没有自动触发则用 workflow_dispatch 触发；
    5. 校验 https://www.taromesh.com/support 已包含新支持邮箱（可用 -SkipVerify 跳过）。

  凭据只从 -GitHubToken / GITHUB_TOKEN 环境变量 / -TokenFile / .tmp/gh_token.txt /
  git credential 读取，不写入仓库。Vercel/EdgeOne 的 Token 由 GitHub Actions Secrets 提供。

.EXAMPLE
  pwsh -File scripts/deploy-web.ps1

.EXAMPLE
  # 只触发部署（taromesh-web 已推送过）
  pwsh -File scripts/deploy-web.ps1 -SkipPush

.EXAMPLE
  # 推送并触发，但不等待、不校验线上页面
  pwsh -File scripts/deploy-web.ps1 -SkipWait -SkipVerify
#>
[CmdletBinding()]
param(
    [string]$Repo = 'huayii/taromesh',
    [string]$GitHubToken = '',
    [string]$TokenFile = '',
    [switch]$SkipPush,
    [switch]$SkipWait,
    [switch]$SkipVerify,
    [int]$TimeoutMinutes = 30,
    [string]$Message = ''
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location -LiteralPath $root

function Write-Section([string]$Text) { Write-Host ''; Write-Host "== $Text" -ForegroundColor Cyan }
function Write-Ok([string]$Text) { Write-Host "  [ok] $Text" -ForegroundColor Green }
function Write-Note([string]$Text) { Write-Host "  -- $Text" -ForegroundColor DarkGray }

# ---- GitHub 凭据 -----------------------------------------------------------
if (-not $GitHubToken -and $env:GITHUB_TOKEN) { $GitHubToken = $env:GITHUB_TOKEN }
if (-not $GitHubToken -and $TokenFile -and (Test-Path -LiteralPath $TokenFile)) {
    $GitHubToken = (Get-Content -LiteralPath $TokenFile -Raw).Trim()
}
if (-not $GitHubToken -and (Test-Path -LiteralPath '.tmp/gh_token.txt')) {
    $GitHubToken = (Get-Content -LiteralPath '.tmp/gh_token.txt' -Raw).Trim()
}
if (-not $GitHubToken) {
    $cred = @('protocol=https', 'host=github.com', '', '') -join "`n" | git credential fill 2>$null
    $GitHubToken = (($cred | Select-String '^password=') -replace '^password=', '').Trim()
}
if (-not $GitHubToken) {
    throw '未找到 GitHub 凭据（-GitHubToken / GITHUB_TOKEN / -TokenFile / .tmp/gh_token.txt）'
}
$ghHeaders = @{
    Authorization          = "Bearer $GitHubToken"
    Accept                 = 'application/vnd.github+json'
    'User-Agent'           = 'taromesh-deploy-web'
}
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
Write-Host "GitHub 账号：$($me.login)" -ForegroundColor DarkGray

$newSha = ''
if (-not $SkipPush) {
    Write-Section '导出公开树（脱敏 + 敏感信息扫描）'
    & pwsh -NoProfile -File scripts/export-open-source.ps1 -Dest dist/open-source -Force
    if ($LASTEXITCODE -ne 0) { throw 'export-open-source.ps1 失败（敏感扫描未通过？）' }

    $webSource = Join-Path $root 'dist/open-source/taromesh-web'
    if (-not (Test-Path -LiteralPath (Join-Path $webSource 'package.json'))) {
        throw "导出树缺少 taromesh-web：$webSource"
    }

    Write-Section "准备仅包含 taromesh-web 变更的提交（$Repo main）"
    if (-not $Message) { $Message = "deploy(web): update taromesh-web $(Get-Date -Format 'yyyy-MM-dd HH:mm')" }
    $env:GITHUB_TOKEN = $GitHubToken
    $pushOut = node scripts/ci/push-web-deploy.mjs --source $webSource --repo $Repo --message $Message
    if ($LASTEXITCODE -ne 0) { throw 'GitHub API 推送失败' }
    $pushOut | ForEach-Object { Write-Host $_ }
    $shaLine = $pushOut | Where-Object { $_ -like 'RESULT_SHA=*' } | Select-Object -Last 1
    $newSha = ($shaLine -replace '^RESULT_SHA=', '').Trim()
    if (-not $newSha) { throw '未获得推送后的 commit SHA' }
    $changedLine = $pushOut | Where-Object { $_ -like 'CHANGED=*' } | Select-Object -Last 1
    Write-Ok "main -> $newSha ($changedLine)"
}

# ---- 找到或触发 Deploy Web 工作流 -----------------------------------------
function Get-DeployRuns {
    (Invoke-GitHub '/actions/workflows/deploy-web.yml/runs?per_page=30').workflow_runs
}

Write-Section '触发 Deploy Web（Vercel + EdgeOne Pages）'
$run = $null
if ($newSha) {
    Write-Note "等待 push 自动触发的工作流（$($newSha.Substring(0,7))）..."
    for ($i = 0; $i -lt 12; $i++) {
        $runs = @(Get-DeployRuns)
        $run = $runs | Where-Object { $_.head_sha -eq $newSha -and $_.event -eq 'push' } | Sort-Object id | Select-Object -First 1
        if ($run) { break }
        Start-Sleep -Seconds 5
    }
}
if (-not $run) {
    $before = @(Get-DeployRuns) | Sort-Object id -Descending | Select-Object -First 1
    $beforeId = if ($before) { [long]$before.id } else { [long]0 }
    Invoke-GitHub '/actions/workflows/deploy-web.yml/dispatches' 'POST' @{ ref = 'main' } | Out-Null
    Write-Note '已 workflow_dispatch 触发 Deploy Web，等待运行创建...'
    for ($i = 0; $i -lt 20 -and -not $run; $i++) {
        Start-Sleep -Seconds 3
        $run = @(Get-DeployRuns) | Where-Object { [long]$_.id -gt $beforeId } | Sort-Object id | Select-Object -First 1
    }
}
if (-not $run) { throw '未能找到 Deploy Web 工作流运行' }
Write-Host "工作流运行：id=$($run.id) $($run.html_url)"
if ($SkipWait) {
    Write-Host '已跳过等待（-SkipWait）。' -ForegroundColor Green
    exit 0
}

$deadline = (Get-Date).AddMinutes($TimeoutMinutes)
while ($run.status -ne 'completed') {
    if ((Get-Date) -gt $deadline) {
        throw "等待 Deploy Web 超时（run=$($run.id) $($run.html_url)）"
    }
    Write-Note "状态：$($run.status) run=$($run.id)"
    Start-Sleep -Seconds 10
    $run = Invoke-GitHub "/actions/runs/$($run.id)"
}
$jobs = @((Invoke-GitHub "/actions/runs/$($run.id)/jobs").jobs)
foreach ($job in $jobs) {
    $line = "job $($job.name): $($job.status)/$($job.conclusion)"
    if ($job.conclusion -eq 'success') { Write-Host "  [ok] $line" -ForegroundColor Green }
    else { Write-Host "  [!!] $line" -ForegroundColor Red; Write-Host "       $($job.html_url)" }
}
if ($run.conclusion -ne 'success') {
    throw "Deploy Web 未成功：$($run.conclusion) $($run.html_url)"
}
Write-Ok "Deploy Web 成功：$($run.html_url)"

# ---- 校验线上页面 ----------------------------------------------------------
if (-not $SkipVerify) {
    Write-Section '校验线上页面（www.taromesh.com）'
    $verifyCode = "const r=await fetch('https://www.taromesh.com/support',{signal:AbortSignal.timeout(15000)});const t=await r.text();console.log(r.status+' '+(t.includes('support@taromesh.com')?'NEW':'OLD'));"
    $verified = $false
    for ($i = 0; $i -lt 36; $i++) {
        $out = (& node --input-type=module -e $verifyCode 2>$null | Select-Object -Last 1)
        if ($out -match '^200 NEW$') { $verified = $true; break }
        Write-Note "等待 CDN 刷新（$i/36）：$out"
        Start-Sleep -Seconds 5
    }
    if (-not $verified) { throw '线上页面尚未包含 support@taromesh.com（CDN 缓存未刷新或部署未生效）' }
    Write-Ok 'www.taromesh.com/support 已返回新的支持邮箱'
}

Write-Host ''
Write-Host 'taromesh-web 推送与部署完成。' -ForegroundColor Green
