#requires -Version 7.0
<#
.SYNOPSIS
  TaroMesh 全平台一键构建（串行），产物汇总到 dist/<platform>/。

.DESCRIPTION
  按平台依次调用既有的一键脚本，避免并行构建导致的内存/磁盘峰值：

    windows        scripts/build.ps1 -Components all -Package
    linux-static   scripts/build-linux.ps1 -BuildHost <host> -Static
    linux-desktop  scripts/build-linux.ps1 -BuildHost <host>
    macos          scripts/build.macos.sh --release (+ TAROMESH_ALLOW_ADHOC=1 dmg)
    ios            scripts/build.ios.sh --release（模拟器，免签名）
    android        scripts/build.android.ps1
    openwrt-arm64  scripts/build.openwrt.ps1 -Target aarch64 -Mode <mode>
    openwrt-mips   scripts/build.openwrt.ps1 -Target mips -Mode package

  需求：Windows 开发机 + pwsh 7；Linux 构建机可 SSH（rustdevhost）；
  OpenWrt 构建机可 SSH（devhost）；Mac 构建机可 SSH（apple@...）。
  空间不足时请先清理构建机上的旧 target / 临时目录（见 docs/internal/ENVIRONMENT.md）。

.PARAMETER Platforms
  要构建的平台子集，默认全部 8 个。

.PARAMETER LinuxHost
  构建 Linux（static/desktop）的 SSH 主机，默认 rustdevhost。

.PARAMETER OpenWrtHost
  构建 OpenWrt 的 SSH 主机，默认 devhost。

.PARAMETER MacHost
  macOS/iOS 构建机 SSH 目标，默认 apple@198.18.18.49。

.PARAMETER OpenWrtMode
  aarch64 的构建形态：package（只出 ipk，默认）/ firmware / all。

.PARAMETER SkipTests
  跳过各平台的 cargo 测试（仅构建产物时使用）。

.PARAMETER SkipDeploy
  Linux 构建后不部署到 deploy-host（默认就不部署）。

.PARAMETER ContinueOnError
  某个平台失败后继续构建其余平台（默认立即停止）。

.EXAMPLE
  pwsh -File scripts/build-all.ps1

.EXAMPLE
  pwsh -File scripts/build-all.ps1 -Platforms windows,linux-static,linux-desktop -SkipTests

.EXAMPLE
  pwsh -File scripts/build-all.ps1 -LinuxHost rustdevhost -OpenWrtHost devhost -ContinueOnError
#>
[CmdletBinding()]
param(
    [ValidateSet('windows', 'linux-static', 'linux-desktop', 'macos', 'ios', 'android', 'openwrt-arm64', 'openwrt-mips')]
    [string[]]$Platforms = @('windows', 'linux-static', 'linux-desktop', 'macos', 'ios', 'android', 'openwrt-arm64', 'openwrt-mips'),

    [string]$LinuxHost = 'rustdevhost',
    [string]$OpenWrtHost = 'devhost',
    [string]$MacHost = 'apple@198.18.18.49',

    [ValidateSet('package', 'firmware', 'all')]
    [string]$OpenWrtMode = 'package',

    [switch]$SkipTests,
    [switch]$SkipDeploy,
    [switch]$ContinueOnError
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location $repo
$env:TAROMESH_MACOS_HOST = $MacHost

$results = New-Object System.Collections.Generic.List[object]

function Invoke-Platform([string]$Name, [scriptblock]$Action) {
    Write-Host ""
    Write-Host "===== $Name =====" -ForegroundColor Cyan
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        & $Action
        if ($LASTEXITCODE -ne 0) { throw "退出码 $LASTEXITCODE" }
        $results.Add([pscustomobject]@{ Platform = $Name; Status = 'OK'; Minutes = [math]::Round($sw.Elapsed.TotalMinutes, 1) })
    } catch {
        $results.Add([pscustomobject]@{ Platform = $Name; Status = "FAIL: $($_.Exception.Message)"; Minutes = [math]::Round($sw.Elapsed.TotalMinutes, 1) })
        if (-not $ContinueOnError) {
            Write-Host "平台 $Name 失败，终止（-ContinueOnError 可跳过）。" -ForegroundColor Red
            throw
        }
    }
}

foreach ($p in $Platforms) {
    switch ($p) {
        'windows' {
            Invoke-Platform $p {
                & pwsh -NoProfile -File (Join-Path $PSScriptRoot 'build.ps1') -Components all -Package -Jobs 2
            }
        }
        'linux-static' {
            $args = @('-BuildHost', $LinuxHost, '-Static', '-SkipDeploy')
            if ($SkipTests) { $args += '-SkipTests' }
            Invoke-Platform $p {
                & pwsh -NoProfile -File (Join-Path $PSScriptRoot 'build-linux.ps1') @args
            }
        }
        'linux-desktop' {
            $args = @('-BuildHost', $LinuxHost, '-SkipDeploy')
            if ($SkipTests) { $args += '-SkipTests' }
            Invoke-Platform $p {
                & pwsh -NoProfile -File (Join-Path $PSScriptRoot 'build-linux.ps1') @args
            }
        }
        'macos' {
            Invoke-Platform $p {
                $macArgs = @('scripts/build.macos.sh', '--release', '--skip-e2e')
                if ($SkipTests) { $macArgs += '--skip-tests' }
                & bash @macArgs
                if ($LASTEXITCODE -ne 0) { throw "build.macos.sh 退出码 $LASTEXITCODE" }
                # 生成 .dmg（无 Developer ID profile 时用 ad-hoc；正式分发请按
                # docs/internal 设置 TAROMESH_SIGN_IDENTITY + profile 后去掉 ALLOW_ADHOC）。
                $env:TAROMESH_ALLOW_ADHOC = '1'
                & bash scripts/build.macos-app.sh --skip-build
                Remove-Item Env:TAROMESH_ALLOW_ADHOC -ErrorAction SilentlyContinue
            }
        }
        'ios' {
            Invoke-Platform $p {
                & bash scripts/build.ios.sh --release
            }
        }
        'android' {
            $args = @('-SkipTests')
            Invoke-Platform $p {
                & pwsh -NoProfile -File (Join-Path $PSScriptRoot 'build.android.ps1') @args
            }
        }
        'openwrt-arm64' {
            Invoke-Platform $p {
                & pwsh -NoProfile -File (Join-Path $PSScriptRoot 'build.openwrt.ps1') -Target aarch64 -Mode $OpenWrtMode -RemoteHost $OpenWrtHost
            }
        }
        'openwrt-mips' {
            Invoke-Platform $p {
                & pwsh -NoProfile -File (Join-Path $PSScriptRoot 'build.openwrt.ps1') -Target mips -Mode package -RemoteHost $OpenWrtHost
            }
        }
    }
}

Write-Host ""
Write-Host "===== 构建汇总 =====" -ForegroundColor Green
$results | Format-Table -AutoSize
if (@($results | Where-Object { $_.Status -ne 'OK' }).Count -gt 0) { exit 1 }
