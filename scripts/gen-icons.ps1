#requires -Version 7.0
<#
.SYNOPSIS
  从 assets/branding/taromesh-icon.svg 生成全部平台的应用图标。

.DESCRIPTION
  唯一矢量真源是 assets/branding/taromesh-icon.svg（取自 taromesh_icon_design.html）。
  本脚本负责：

    1. 用 tauri icon（client-gui 已有的 devDependency）把 SVG 栅格化成母版 PNG；
    2. 调 scripts/gen-icons.py 生成 Windows / Linux / macOS / Android / iOS /
       OpenWrt / Web 的全部图标；
    3. 把结果写成 dist/icons/manifest.json，供发布与 CI 核对。

  生成物是「源码的一部分」，需要一起提交：各平台的打包脚本直接消费它们，
  不在各自的构建机器上重新生成（避免不同 Pillow 版本导致图标漂移）。

.EXAMPLE
  pwsh -File scripts/gen-icons.ps1

.EXAMPLE
  pwsh -File scripts/gen-icons.ps1 -Check

.NOTES
  依赖：Node.js（tauri CLI 提供 SVG 到 PNG 的栅格化）、Python 3 + Pillow。
#>
[CmdletBinding()]
param(
    # 只校验现有图标与 manifest（不重新生成）。
    [switch]$Check,
    # 跳过 pnpm install（client-gui 依赖已就绪）。
    [switch]$SkipInstall,
    # 指定带 Pillow 的 Python 解释器（默认自动探测）。
    [string]$Python = "",
    # 只生成写盘计划（artifacts/icons-plan.json），不实际写入图标文件。
    #
    # 受限沙箱 / 只读工作区里无法写 client-gui、android、ios 等目录时，
    # 由宿主进程（或 CI 的提权步骤）执行：
    #   python scripts/gen-icons.py apply --plan artifacts/icons-plan.json
    [switch]$PlanOnly
)

$ErrorActionPreference = "Stop"

$repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $repo

$svg = Join-Path $repo "assets/branding/taromesh-icon.svg"
$svgSmall = Join-Path $repo "assets/branding/taromesh-icon-small.svg"
$previewDir = Join-Path $repo "dist/icons"
$manifest = Join-Path $previewDir "manifest.json"

function Write-Section([string]$Text) {
    Write-Host ""
    Write-Host "== $Text" -ForegroundColor Cyan
}

function Stop-WithError([string]$Message) {
    Write-Host ""
    Write-Host "图标生成失败：$Message" -ForegroundColor Red
    exit 1
}

function Test-PythonExe([string]$Exe) {
    if ([string]::IsNullOrWhiteSpace($Exe)) { return $null }
    if (-not (Test-Path -LiteralPath $Exe)) { return $null }
    try {
        $probe = & $Exe -c "import sys, PIL; sys.stdout.write('%d.%d %s' % (sys.version_info[0], sys.version_info[1], PIL.__version__))" 2>$null
        if ($LASTEXITCODE -ne 0 -or -not $probe) { return $null }
        $parts = [string]$probe -split '\s+'
        if ($parts.Count -lt 2) { return $null }
        return [pscustomobject]@{ Exe = $Exe; Version = $parts[0]; Pillow = $parts[1] }
    }
    catch {
        return $null
    }
}

function Resolve-PythonExe {
    if ($Python) {
        $explicit = Test-PythonExe $Python
        if (-not $explicit) { Stop-WithError "指定的 Python 不可用或缺少 Pillow：$Python" }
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
    Stop-WithError "未找到带 Pillow 的 Python 3。安装：python -m pip install pillow，或用 -Python 指定解释器。"
}

$pythonInfo = Resolve-PythonExe
Write-Host "Python $($pythonInfo.Version)（Pillow $($pythonInfo.Pillow)）：$($pythonInfo.Exe)" -ForegroundColor DarkGray
$genScript = Join-Path $PSScriptRoot "gen-icons.py"

if (-not (Test-Path $svg)) { Stop-WithError "缺少矢量源：$svg" }
if (-not (Test-Path $svgSmall)) {
    Write-Warning "缺少小尺寸精简母版：$svgSmall（16-48px 会退回自动加粗）"
    $svgSmall = ""
}

$tauriDir = Join-Path $repo "client-gui/src-tauri/icons"
$androidRes = Join-Path $repo "android/app/src/main/res"
$iosAppIcon = Join-Path $repo "ios/TaroMeshIOS/Assets.xcassets/AppIcon.appiconset"
$openwrtFiles = Join-Path $repo "openwrt/package/taromesh/files"
$webPublic = @(
    (Join-Path $repo "client-gui/public"),
    (Join-Path $repo "web/app/public")
)

# --------------------------------------------------------------- 生成 ----

if (-not $Check) {
    Write-Section "栅格化矢量母版"
    $rasterDir = Join-Path ([System.IO.Path]::GetTempPath()) ("taromesh-icons-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
    New-Item -ItemType Directory -Force -Path $rasterDir | Out-Null
    try {
        $tauriCli = Join-Path $repo "client-gui/node_modules/@tauri-apps/cli"
        if (-not $SkipInstall -and -not (Test-Path $tauriCli)) {
            Write-Host "  安装 client-gui 依赖（tauri CLI）…" -ForegroundColor DarkGray
            & pnpm --dir client-gui install --frozen-lockfile
            if ($LASTEXITCODE -ne 0) { Stop-WithError "pnpm install 失败（client-gui）" }
        }
        Push-Location (Join-Path $repo "client-gui")
        try {
            $mainOut = Join-Path $rasterDir "main"
            & pnpm exec tauri icon $svg -o $mainOut -p 2048 2>&1 |
                Select-String -Pattern "Creating|error|Error" | ForEach-Object { Write-Host "  $_" -ForegroundColor DarkGray }
            if ($LASTEXITCODE -ne 0) { Stop-WithError "tauri icon 栅格化母版失败（$svg）" }
            if ($svgSmall) {
                $smallOut = Join-Path $rasterDir "small"
                & pnpm exec tauri icon $svgSmall -o $smallOut -p 1024 2>&1 |
                    Select-String -Pattern "Creating|error|Error" | ForEach-Object { Write-Host "  $_" -ForegroundColor DarkGray }
                if ($LASTEXITCODE -ne 0) { Stop-WithError "tauri icon 栅格化小尺寸母版失败（$svgSmall）" }
            }
        }
        finally {
            Pop-Location
        }

        $master = Join-Path $rasterDir "main/2048x2048.png"
        $masterSmall = Join-Path $rasterDir "small/1024x1024.png"
        if (-not (Test-Path $master)) { Stop-WithError "母版 PNG 未生成：$master" }

        Write-Section "生成各平台图标"

        $genArgs = @(
            $genScript, "all",
            "--master", $master,
            "--svg", $svg,
            "--tauri-icons", $tauriDir,
            "--android-res", $androidRes,
            "--ios-appicon", $iosAppIcon,
            # Tauri 的 android init / ios init 从这两个目录取图标；默认生成集也要
            # 同步，否则仓库里会残留旧 logo 的图标。
            "--ios-classic-appicon", (Join-Path $tauriDir "ios"),
            "--android-res-tauri", (Join-Path $tauriDir "android"),
            "--ios-preview", (Join-Path $previewDir "ios"),
            "--openwrt", $openwrtFiles,
            "--tray-assets", (Join-Path $repo "crates/client/assets"),
            "--brand-logo", (Join-Path $repo "crates/client/assets"),
            "--preview", $previewDir
        )
        foreach ($directory in $webPublic) {
            $genArgs += @("--web-public", $directory)
        }
        if ((Test-Path $masterSmall) -and $svgSmall) {
            $genArgs += @("--small", $masterSmall)
        }
        # 先生成「写盘计划」再落地：受限沙箱里 apply 会失败，但计划文件仍在，
        # 可由宿主或 CI 用同一条命令补写，结果完全一致（幂等）。
        $planFile = Join-Path $repo "artifacts/icons-plan.json"
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $planFile) | Out-Null
        & $pythonInfo.Exe @genArgs --plan $planFile
        if ($LASTEXITCODE -ne 0) { Stop-WithError "gen-icons.py 执行失败" }

        if (-not $PlanOnly) {
            & $pythonInfo.Exe $genScript apply --plan $planFile
            if ($LASTEXITCODE -ne 0) {
                Write-Host ""
                Write-Host "写入图标失败（沙箱/权限限制）。计划已保存在：" -ForegroundColor Yellow
                Write-Host "  $planFile" -ForegroundColor Yellow
                Write-Host "请在可写环境执行： python scripts/gen-icons.py apply --plan $planFile" -ForegroundColor Yellow
                exit 1
            }
        }
        else {
            Write-Host "  计划：$planFile（未写入，使用 apply 落地）" -ForegroundColor DarkGray
        }

        if ($PlanOnly) {
            Write-Host ""
            Write-Host "仅生成计划，跳过清单与校验。" -ForegroundColor Yellow
            exit 0
        }

        Write-Section "记录清单"
        $files = New-Object System.Collections.Generic.List[string]
        $trayAssets = Join-Path $repo "crates/client/assets"
        foreach ($item in @($tauriDir, $androidRes, $iosAppIcon, $openwrtFiles, $trayAssets) + $webPublic + @($previewDir)) {
            if (-not (Test-Path $item)) { continue }
            Get-ChildItem $item -Recurse -File |
                Where-Object { $_.Extension -in @(".png", ".ico", ".icns") } |
                ForEach-Object { $files.Add($_.FullName) }
        }
        $recordArgs = @($genScript, "record", "--out", $manifest) + $files.ToArray()
        & $pythonInfo.Exe @recordArgs
        if ($LASTEXITCODE -ne 0) { Stop-WithError "写入图标清单失败" }
    }
    finally {
        if ($rasterDir -and (Test-Path $rasterDir)) {
            Remove-Item $rasterDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

Write-Section "校验"
if (-not (Test-Path $manifest)) { Stop-WithError "缺少清单：$manifest（先不带 -Check 运行一次）" }
& $pythonInfo.Exe $genScript verify --manifest $manifest
if ($LASTEXITCODE -ne 0) { Stop-WithError "图标校验失败（见上方 FAIL 行）" }

Write-Host ""
Write-Host "图标生成完成。" -ForegroundColor Green
Write-Host "  预览：dist/icons/" -ForegroundColor DarkGray
Write-Host "  清单：dist/icons/manifest.json" -ForegroundColor DarkGray
Write-Host "  注意：生成的图标要一起提交（各平台构建机不重新生成）。" -ForegroundColor Yellow