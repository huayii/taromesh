#requires -Version 7.0
<#
.SYNOPSIS
  组装 TaroMesh Windows 安装程序（NSIS）和绿色版 zip，供 scripts/build.ps1 -Package 调用。

  每个架构只产出两份文件：
    TaroMesh-Setup-<版本>-<x64|arm64>.exe  安装程序
    TaroMesh-<版本>-<x64|arm64>.zip        绿色文件夹（与安装目录同布局，可自动更新）

.DESCRIPTION
  安装布局：
    <Program Files>\TaroMesh\            程序（client-gui / updater / uninstall.exe）
    <Program Files>\TaroMesh\service\    守护进程、服务安装器、托盘、wintun.dll
    %ProgramData%\TaroMesh\config.ini    配置（存在则不覆盖，升级/卸载保留）
    %ProgramData%\TaroMesh\certs\        公开 CA
    %ProgramData%\TaroMesh\              运行数据（SQLite/日志/rdp-shared）

  安装程序会：
    1. 只按注册表判断是否安装过（绿色目录不算）；
    2. 有旧版本则先静默运行旧 uninstall.exe（保留配置/数据）；
    3. 自动注册并启动 Windows 服务（UAC 提权由安装器请求）；
    4. 写入控制面板卸载项与 uninstall.exe。
  卸载程序会停止/删除服务、删除程序文件，配置与数据默认保留（/PURGE 删除）。

  签名（默认开启）：
    - 正式证书：-SignPfx <file.pfx> -SignPassword <pw>
      或环境变量 TAROMESH_WIN_SIGN_PFX / TAROMESH_WIN_SIGN_PASSWORD；
    - 证书存储：-SignThumbprint <sha1> [-SignMachineStore]
      或环境变量 TAROMESH_WIN_SIGN_THUMBPRINT；
    - 都没有时自动生成开发自签名证书（只有本机信任，不能消除 SmartScreen）；
    - -NoSign 可跳过签名。

.EXAMPLE
  pwsh -File scripts/package-windows-installer.ps1 `
    -CargoDir target/release `
    -TauriDir client-gui/src-tauri/target/release `
    -OutDir dist/windows
#>
[CmdletBinding()]
param(
    [string]$Repo = "",
    # cargo 产物目录（target/release 或 target/<triple>/release）
    [string]$CargoDir = "",
    # Tauri 产物目录（client-gui/src-tauri/target/release）
    [string]$TauriDir = "",
    [string]$OutDir = "",
    [string]$Version = "",
    [string]$OutputFile = "",
    # x64 / arm64：决定默认输出文件名和安装器架构校验。
    [ValidateSet("x64", "arm64")]
    [string]$Arch = "x64",
    # debug 构建：输出文件名加 -debug 后缀
    [ValidateSet("release", "debug")]
    [string]$Mode = "release",
    [string]$Makensis = "",

    # ---- Authenticode 签名 ----
    # 跳过签名（CI 没证书时临时使用）。
    [switch]$NoSign,
    # 正式证书：PFX 文件 + 密码（也可用环境变量 TAROMESH_WIN_SIGN_PFX/_PASSWORD）。
    [string]$SignPfx = $env:TAROMESH_WIN_SIGN_PFX,
    [string]$SignPassword = $env:TAROMESH_WIN_SIGN_PASSWORD,
    # 或使用证书存储里的指纹（TAROMESH_WIN_SIGN_THUMBPRINT）。
    [string]$SignThumbprint = $env:TAROMESH_WIN_SIGN_THUMBPRINT,
    # 指纹在 LocalMachine 存储时使用。
    [switch]$SignMachineStore,
    # 时间戳服务；置空则不加时间戳。
    [string]$TimestampUrl = "http://timestamp.digicert.com"
)

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "archive-utils.ps1")
if (-not $Repo) { $Repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path }
$Repo = (Resolve-Path $Repo).Path

function Resolve-RepoPath([string]$Path, [string]$Fallback) {
    $value = if ($Path) { $Path } else { $Fallback }
    if ([System.IO.Path]::IsPathRooted($value)) { return $value }
    return (Join-Path $Repo $value)
}

function Find-SignTool {
    $command = Get-Command "signtool.exe" -ErrorAction SilentlyContinue
    if ($command) { return $command.Source }
    $kits = Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\bin"
    if (Test-Path $kits) {
        $candidates = Get-ChildItem $kits -Directory | Sort-Object Name -Descending | ForEach-Object {
            Join-Path $_.FullName "x64\signtool.exe"
        } | Where-Object { Test-Path $_ }
        if ($candidates) { return ($candidates | Select-Object -First 1) }
    }
    throw "未找到 signtool.exe：请安装 Windows SDK，或用 -NoSign 跳过签名。"
}

# 开发用自签名代码签名证书：优先复用已存在的，避免每次构建都换一张。
function Get-DevSigningThumbprint {
    $subject = "CN=TaroMesh Development Code Signing"
    $store = New-Object System.Security.Cryptography.X509Certificates.X509Store("My", "CurrentUser")
    $store.Open("ReadOnly")
    try {
        $existing = $store.Certificates | Where-Object {
            $_.Subject -eq $subject -and $_.HasPrivateKey -and $_.NotAfter -gt (Get-Date)
        } | Select-Object -First 1
        if ($existing) { return $existing.Thumbprint }
    } finally {
        $store.Close()
    }
    # New-SelfSignedCertificate 属于 Windows PowerShell 的 PKI 模块；用
    # powershell.exe 生成，避免 pwsh 7 的模块兼容问题。
    $script = @'
$cert = New-SelfSignedCertificate -Type CodeSigningCert `
  -Subject 'CN=TaroMesh Development Code Signing' `
  -CertStoreLocation 'Cert:\CurrentUser\My' `
  -KeyUsage DigitalSignature `
  -NotAfter (Get-Date).AddYears(3) `
  -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3')
$cert.Thumbprint
'@
    $thumb = & powershell.exe -NoProfile -Command $script
    if ($LASTEXITCODE -ne 0 -or -not $thumb) {
        throw "生成开发签名证书失败；请用 -SignPfx/环境变量提供正式证书，或 -NoSign 跳过。"
    }
    return ($thumb | Select-Object -Last 1).Trim()
}

function Invoke-AuthenticodeSign([string]$File) {
    if ($NoSign) { return }
    if (-not (Test-Path $File)) { throw "待签名文件不存在：$File" }
    $signtool = Find-SignTool
    $signArgs = @("sign", "/fd", "SHA256")
    $usingDev = $false
    if ($SignPfx) {
        $pfxPath = (Resolve-Path $SignPfx -ErrorAction Stop).Path
        $signArgs += @("/f", $pfxPath)
        if ($SignPassword) { $signArgs += @("/p", $SignPassword) }
    } else {
        $thumbprint = $SignThumbprint
        if (-not $thumbprint) {
            $thumbprint = Get-DevSigningThumbprint
            $usingDev = $true
        }
        $signArgs += @("/sha1", $thumbprint)
        if ($SignMachineStore) { $signArgs += "/sm" }
    }

    $plainArgs = $signArgs + @($File)
    if ($TimestampUrl) {
        $timestampArgs = $signArgs + @("/tr", $TimestampUrl, "/td", "SHA256", $File)
        & $signtool @timestampArgs
        if ($LASTEXITCODE -ne 0) {
            Write-Warning "时间戳服务不可用（$TimestampUrl），改为不带时间戳签名"
            & $signtool @plainArgs
        }
    } else {
        & $signtool @plainArgs
    }
    if ($LASTEXITCODE -ne 0) {
        throw "signtool 签名失败（退出码 $LASTEXITCODE）：$File"
    }

    $signature = Get-AuthenticodeSignature $File
    if (-not $signature.SignerCertificate) {
        throw "签名后读取不到证书：$File"
    }
    Write-Host ("   已签名：{0}" -f $signature.SignerCertificate.Subject) -ForegroundColor Green
    Write-Host ("   签名状态：{0}" -f $signature.Status) -ForegroundColor DarkGray
    if ($usingDev) {
        Write-Warning ("使用开发自签名证书 {0}；正式发布请设置 TAROMESH_WIN_SIGN_PFX/_PASSWORD 或 TAROMESH_WIN_SIGN_THUMBPRINT。" -f $signature.SignerCertificate.Thumbprint)
    }
}

$cargo = Resolve-RepoPath $CargoDir "target\release"
$tauri = Resolve-RepoPath $TauriDir "client-gui\src-tauri\target\release"
$outDir = Resolve-RepoPath $OutDir "dist\windows"

if (-not $Version) {
    $cargoToml = Get-Content (Join-Path $Repo "Cargo.toml") -Raw
    if ($cargoToml -match '(?m)^version = "([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw "无法从 Cargo.toml 读取版本号"
    }
}
$versionParts = @($Version.Split('.') + @('0', '0', '0'))[0..3]
$version4 = $versionParts -join '.'

$suffix = if ($Mode -eq "debug") { "-debug" } else { "" }
if (-not $OutputFile) {
    $OutputFile = Join-Path $outDir "TaroMesh-Setup-$Version-$Arch$suffix.exe"
} elseif (-not [System.IO.Path]::IsPathRooted($OutputFile)) {
    $OutputFile = Join-Path $Repo $OutputFile
}
$zipFile = Join-Path (Split-Path -Parent $OutputFile) "TaroMesh-$Version-$Arch$suffix.zip"

# ---- 文件清单（桌面绿色包布局；clientd 是服务器版独立守护进程，不能放进
# 桌面安装包——service-installer 会优先选 clientd，桌面端就变成服务器节点了）----
$files = @(
    @{ From = (Join-Path $tauri "client-gui.exe");        To = "client-gui.exe";        Required = $true },
    @{ From = (Join-Path $cargo "taromesh-updater.exe");  To = "taromesh-updater.exe";  Required = $true },
    @{ From = (Join-Path $cargo "client.exe");            To = "service\client.exe";    Required = $true },
    @{ From = (Join-Path $cargo "service-installer.exe"); To = "service\service-installer.exe"; Required = $true },
    @{ From = (Join-Path $cargo "taromesh-tray.exe");     To = "service\taromesh-tray.exe";     Required = $true },
    @{ From = (Join-Path $Repo "wintun.dll");             To = "service\wintun.dll";    Required = $true },
    @{ From = (Join-Path $Repo "client-gui\config.default.ini"); To = "config.ini";     Required = $true },
    @{ From = (Join-Path $Repo "certs\dev-ca.crt");       To = "certs\dev-ca.crt";      Required = $true }
)

$missing = @($files | Where-Object { $_.Required -and -not (Test-Path $_.From) })
if ($missing.Count -gt 0) {
    $lines = $missing | ForEach-Object { "  - $($_.From)" }
    throw ("缺少 Windows 安装包所需文件：`n" + ($lines -join "`n") + "`n" +
        "请先完成 release 构建（pwsh -File scripts/build.ps1 -Components client,client-gui）；" +
        "证书缺失时执行 pwsh -File scripts/gen-dev-certs.ps1。")
}

$icon = Join-Path $Repo "client-gui\src-tauri\icons\icon.ico"
if (-not (Test-Path $icon)) {
    throw "缺少安装程序图标：$icon（执行 pwsh -File scripts/gen-icons.ps1）"
}

$nsi = Join-Path $PSScriptRoot "installer\windows\taromesh.nsi"
if (-not (Test-Path $nsi)) { throw "缺少 NSIS 脚本：$nsi" }

if (-not $Makensis) {
    $candidates = @(
        (Join-Path $env:LOCALAPPDATA "tauri\NSIS\Bin\makensis.exe"),
        (Join-Path $env:LOCALAPPDATA "tauri\NSIS\makensis.exe"),
        (Join-Path ${env:ProgramFiles(x86)} "NSIS\makensis.exe"),
        (Join-Path $env:ProgramFiles "NSIS\makensis.exe")
    )
    $Makensis = $candidates | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
    if (-not $Makensis) {
        $command = Get-Command "makensis" -ErrorAction SilentlyContinue
        if ($command) { $Makensis = $command.Source }
    }
}
if (-not $Makensis -or -not (Test-Path $Makensis)) {
    throw ("未找到 makensis（NSIS）。`n" +
        "Tauri 构建过 Windows 包时通常已自带：$env:LOCALAPPDATA\tauri\NSIS\Bin\makensis.exe；`n" +
        "或安装 NSIS 3.x，再用 -Makensis <路径> 指定。")
}

$stage = Join-Path $env:TEMP ("taromesh-win-installer-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $stage -Force | Out-Null
try {
    foreach ($item in $files) {
        $dest = Join-Path $stage $item.To
        New-Item -ItemType Directory -Path (Split-Path -Parent $dest) -Force | Out-Null
        Copy-Item $item.From $dest -Force
    }

    New-Item -ItemType Directory -Path (Split-Path -Parent $OutputFile) -Force | Out-Null

    # 脚本含中文，源码是 UTF-8（无 BOM）：显式声明输入编码，否则
    # makensis 会按系统 ANSI 代码页读取并报 "Bad text encoding"。
    $arguments = @(
        "-INPUTCHARSET", "UTF8",
        "/DVERSION=$Version",
        "/DVERSION4=$version4",
        "/DARCH=$Arch",
        "/DSTAGE=$stage",
        "/DOUTFILE=$OutputFile",
        "/DICONFILE=$icon",
        $nsi
    )
    Write-Host "== 生成 Windows 安装程序" -ForegroundColor Cyan
    Write-Host "   makensis: $Makensis" -ForegroundColor DarkGray
    Write-Host "   输出: $OutputFile" -ForegroundColor DarkGray
    & $Makensis @arguments
    if ($LASTEXITCODE -ne 0) {
        throw "makensis 失败（退出码 $LASTEXITCODE）"
    }
    if (-not (Test-Path $OutputFile)) {
        throw "makensis 完成但未生成 $OutputFile"
    }
    # 从**未签名**安装器提取 NSIS 卸载器模板放进绿色 zip：安装版旧更新器在
    # 目录交换时会丢掉旧的 uninstall.exe，新托盘/更新器可用该模板补回。
    # 必须在 Authenticode 签名前提取：SignTool 写入证书表后 7-Zip 会把该条目
    # 识别成原始 uninstall.exe.nsis，拿不到可执行卸载器。
    $sevenZip = @(
        (Get-Command "7z.exe" -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -ErrorAction SilentlyContinue),
        (Get-Command "7za.exe" -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -ErrorAction SilentlyContinue),
        (Join-Path $env:ProgramFiles "7-Zip\7z.exe"),
        (Join-Path ${env:ProgramFiles(x86)} "7-Zip\7z.exe"),
        (Join-Path $env:LOCALAPPDATA "scoop\shims\7z.exe")
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
    if (-not $sevenZip) {
        throw "缺少 7z.exe：生成卸载器模板需要 7-Zip（GitHub Actions runner 默认自带）。"
    }
    $uninstTmp = Join-Path ([System.IO.Path]::GetTempPath()) ("taromesh-uninst-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $uninstTmp -Force | Out-Null
    try {
        & $sevenZip e $OutputFile "-o$uninstTmp" "uninstall.exe" -y | Out-Null
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath (Join-Path $uninstTmp "uninstall.exe"))) {
            throw "从安装器提取 uninstall.exe 模板失败（7z 退出码 $LASTEXITCODE）"
        }
        Copy-Item (Join-Path $uninstTmp "uninstall.exe") (Join-Path $stage "service\TaroMeshUninstall.exe.template") -Force
    } finally {
        Remove-Item $uninstTmp -Recurse -Force -ErrorAction SilentlyContinue
    }
    Invoke-AuthenticodeSign $OutputFile
    # 绿色包与安装器使用同一份 staged 布局（service/ 子目录、wintun.dll、
    # 配置模板与 CA），这样 updater apply 可直接对绿色目录原子替换，
    # 也避免再额外复制 Tauri 的 setup.exe / msi。
    Write-Host "== 生成 Windows 绿色包（zip）" -ForegroundColor Cyan
    Remove-Item -LiteralPath $zipFile -Force -ErrorAction SilentlyContinue
    New-ZipFromDirectory -SourceDir $stage -ZipPath $zipFile
    $zipSize = (Get-Item $zipFile).Length / 1MB
    Write-Host ("   完成：{0}（{1:N1} MB）" -f $zipFile, $zipSize) -ForegroundColor Green
    $size = (Get-Item $OutputFile).Length / 1MB
    Write-Host ("   完成：{0}（{1:N1} MB）" -f $OutputFile, $size) -ForegroundColor Green
    return $OutputFile
}
finally {
    Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
}
