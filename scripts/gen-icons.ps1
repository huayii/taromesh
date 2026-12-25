#requires -Version 7.0
<#
.SYNOPSIS
  从 assets/branding/ 下的四份 SVG 母版生成全部平台图标。

.DESCRIPTION
  唯一矢量真源：
    assets/branding/taromesh-icon.svg          大尺寸彩色主标（>=64px）
    assets/branding/taromesh-icon-small.svg    小尺寸彩色母版（<=48px）
    assets/branding/taromesh-icon-bg.svg       黑白商标大图
    assets/branding/taromesh-icon-bg-small.svg 黑白商标小尺寸母版

  生成逻辑全部在 scripts/gen-icons.py：按目标像素尺寸用 tauri icon 直接栅格化
  SVG，再由 Pillow 合成 Windows / Linux / macOS / Android / iOS / OpenWrt /
  Web 的全部图标，并写入 dist/icons/manifest.json。

  Windows / Linux / macOS 构建机直接消费入库的图标，不在构建时重新生成。

.EXAMPLE
  pwsh -File scripts/gen-icons.ps1

.EXAMPLE
  pwsh -File scripts/gen-icons.ps1 -Check

.NOTES
  依赖：Node.js + client-gui 的 @tauri-apps/cli（pnpm install）、Python 3 + Pillow。
#>
[CmdletBinding()]
param(
    # 只校验现有图标与 manifest（不重新生成，CI 用）。
    [switch]$Check,
    # 指定带 Pillow 的 Python 解释器（默认自动探测）。
    [string]$Python = ""
)

$ErrorActionPreference = "Stop"
$repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $repo

function Test-PythonExe([string]$Exe) {
    if ([string]::IsNullOrWhiteSpace($Exe)) { return $null }
    if (-not (Test-Path -LiteralPath $Exe)) { return $null }
    try {
        $probe = & $Exe -c "import sys, PIL; sys.stdout.write('%d.%d %s' % (sys.version_info[0], sys.version_info[1], PIL.__version__))" 2>$null
        if ($LASTEXITCODE -ne 0 -or -not $probe) { return $null }
        return [pscustomobject]@{ Exe = $Exe; Probe = [string]$probe }
    }
    catch { return $null }
}

function Resolve-PythonExe {
    if ($Python) {
        $explicit = Test-PythonExe $Python
        if (-not $explicit) {
            Write-Host "指定的 Python 不可用或缺少 Pillow：$Python" -ForegroundColor Red
            exit 1
        }
        return $explicit
    }
    if ($env:TAROMESH_PYTHON) {
        $fromEnv = Test-PythonExe $env:TAROMESH_PYTHON
        if ($fromEnv) { return $fromEnv }
    }
    foreach ($candidate in @("python", "python3", "py")) {
        $command = Get-Command $candidate -ErrorAction SilentlyContinue
        if (-not $command) { continue }
        $found = Test-PythonExe $command.Source
        if ($found) { return $found }
    }
    Write-Host "未找到带 Pillow 的 Python 3。安装：python -m pip install pillow，或用 -Python 指定解释器。" -ForegroundColor Red
    exit 1
}

$pythonInfo = Resolve-PythonExe
Write-Host "Python（Pillow）：$($pythonInfo.Exe)" -ForegroundColor DarkGray
$genScript = Join-Path $PSScriptRoot "gen-icons.py"
$manifest = Join-Path $repo "dist/icons/manifest.json"

if ($Check) {
    if (-not (Test-Path $manifest)) {
        Write-Host "缺少清单：$manifest（先运行 pwsh -File scripts/gen-icons.ps1）" -ForegroundColor Red
        exit 1
    }
    & $pythonInfo.Exe $genScript verify --manifest $manifest
    if ($LASTEXITCODE -ne 0) { exit 1 }
    exit 0
}

& $pythonInfo.Exe $genScript all
if ($LASTEXITCODE -ne 0) {
    Write-Host "图标生成失败。" -ForegroundColor Red
    exit 1
}
Write-Host "  预览：dist/icons/" -ForegroundColor DarkGray
Write-Host "  清单：dist/icons/manifest.json" -ForegroundColor DarkGray
Write-Host "  注意：生成的图标要一起提交（各平台构建机不重新生成）。" -ForegroundColor Yellow
