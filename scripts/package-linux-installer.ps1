#requires -Version 7.0
<#
.SYNOPSIS
  把 Linux 二进制打包成可直接分发的安装程序（绿色 zip + 自解压 .run）。

.DESCRIPTION
  三种包，文件名固定为 taromesh-<类型>-<版本>-linux-<架构>.run / .zip：
    （默认）taromesh-server-...  Linux 静态节点：clientd + client-web（musl、无 RDP）
    -WebServer              web-server 控制面（musl 静态）
    -Desktop                Linux 桌面版：client（含 RDP）+ client-gui + 托盘（glibc 动态）

  .zip 是绿色文件夹（顶层同名目录）；.run 是同内容的单文件安装器，
  供 sudo sh xxx.run 使用。

.EXAMPLE
  pwsh -File scripts/package-linux-installer.ps1 -BinDir dist/linux-static -Arch x86_64

.EXAMPLE
  pwsh -File scripts/package-linux-installer.ps1 -WebServer -BinDir dist/linux-static -Arch aarch64

.EXAMPLE
  pwsh -File scripts/package-linux-installer.ps1 -Desktop -BinDir dist/linux -Arch x86_64
#>
[CmdletBinding()]
param(
    [string]$Repo = "",
    [Parameter(Mandatory = $true)][string]$BinDir,
    [string]$OutDir = "",
    [string]$Version = "",
    [string]$Arch = "x86_64",
    [string]$ConfigExample = "",
    [string]$CertsDir = "",
    [string]$InstallerScriptsDir = "",
    # 桌面版：client + client-gui + 托盘 + 服务安装器（glibc/GTK/WebKitGTK）
    [switch]$Desktop,
    # 独立 web-server 控制面（musl 静态）
    [switch]$WebServer,
    [string]$IconFile = "",
    # 额外放进 bin/ 的二进制名（仅静态节点包）
    [string[]]$ExtraBinaries = @()
)

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "archive-utils.ps1")
if ($Desktop -and $WebServer) { throw "-Desktop 与 -WebServer 不能同时使用" }
if (-not $Repo) { $Repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path }
$Repo = (Resolve-Path $Repo).Path

function Resolve-RepoPath([string]$Path, [string]$Fallback) {
    $value = if ($Path) { $Path } else { $Fallback }
    if ([System.IO.Path]::IsPathRooted($value)) { return $value }
    return (Join-Path $Repo $value)
}

$bin = Resolve-RepoPath $BinDir "dist\linux-static"
$out = Resolve-RepoPath $OutDir $bin
$configFallback = if ($WebServer) { "scripts\installer\linux\web-server.config.ini" } else { "client-gui\config.default.ini" }
$config = Resolve-RepoPath $ConfigExample $configFallback
$certs = Resolve-RepoPath $CertsDir "certs"
$installerScripts = Resolve-RepoPath $InstallerScriptsDir "scripts\installer\linux"

if (-not $Version) {
    $cargoToml = Get-Content (Join-Path $Repo "Cargo.toml") -Raw
    if ($cargoToml -match '(?m)^version = "([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw "无法从 Cargo.toml 读取版本号"
    }
}

if ($WebServer) {
    $pkgKind = "web-server"
    $stageName = "taromesh-web-server-$Version-linux-$Arch"
    $installerName = "web-server-install.sh"
    $uninstallerName = "web-server-uninstall.sh"
    $requiredBins = @("web-server")
} elseif ($Desktop) {
    $pkgKind = "desktop"
    $stageName = "taromesh-desktop-$Version-linux-$Arch"
    $installerName = "desktop-install.sh"
    $uninstallerName = "desktop-uninstall.sh"
    $requiredBins = @("client", "client-gui", "service-installer", "taromesh-tray", "taromesh-updater")
} else {
    $pkgKind = "server"
    $stageName = "taromesh-server-$Version-linux-$Arch"
    $installerName = "install.sh"
    $uninstallerName = "uninstall.sh"
    $requiredBins = @("clientd", "client-web")
}

foreach ($required in $requiredBins) {
    if (-not (Test-Path (Join-Path $bin $required))) {
        $hint = switch ($pkgKind) {
            "desktop" { "请先构建 Linux 桌面版（scripts/build-linux.ps1，非 -Static）" }
            "web-server" { "请先构建 musl 静态 web-server" }
            default { "请先运行：pwsh -File scripts/build.ps1 -Platform linux -Static -Package（或 scripts/build-linux.ps1 -Static）" }
        }
        throw "缺少 $bin/$required。$hint"
    }
}
if (-not (Test-Path $config)) { throw "缺少配置模板：$config" }
if (-not (Test-Path (Join-Path $installerScripts $installerName))) {
    throw "缺少安装脚本：$installerScripts/$installerName"
}
if (-not (Test-Path (Join-Path $installerScripts $uninstallerName))) {
    throw "缺少卸载脚本：$installerScripts/$uninstallerName"
}
if ($Desktop) {
    $icon = Resolve-RepoPath $IconFile "client-gui\src-tauri\icons\icon.png"
    if (-not (Test-Path $icon)) { throw "缺少桌面图标：$icon" }
}

New-Item -ItemType Directory -Path $out -Force | Out-Null
# Linux 的 PowerShell 没有 $env:TEMP（只有 TMPDIR）；GetTempPath() 跨平台。
$stageParent = Join-Path ([System.IO.Path]::GetTempPath()) ("taromesh-linux-installer-" + [guid]::NewGuid().ToString("N"))
$stage = Join-Path $stageParent $stageName

function Write-TextLf([string]$Path, [string]$Text) {
    $normalized = $Text -replace "`r`n", "`n" -replace "`r", "`n"
    [System.IO.File]::WriteAllText($Path, $normalized, [System.Text.UTF8Encoding]::new($false))
}

function Copy-LfScript([string]$From, [string]$To) {
    Write-TextLf $To (Get-Content $From -Raw)
}

try {
    New-Item -ItemType Directory -Path (Join-Path $stage "bin") -Force | Out-Null
    New-Item -ItemType Directory -Path (Join-Path $stage "share") -Force | Out-Null

    if ($Desktop) {
        foreach ($name in @("client", "service-installer", "taromesh-tray", "taromesh-updater", "ipc-probe")) {
            $source = Join-Path $bin $name
            if (Test-Path $source) { Copy-Item $source (Join-Path $stage "bin\$name") -Force }
        }
        Copy-Item (Join-Path $bin "client-gui") (Join-Path $stage "bin\client-gui") -Force
        Copy-Item $icon (Join-Path $stage "share\taromesh.png") -Force
        $desktopEntry = @"
[Desktop Entry]
Type=Application
Name=TaroMesh
Comment=TaroMesh mesh networking and remote desktop
Exec=/opt/taromesh/client-gui
Icon=taromesh
Terminal=false
Categories=Network;RemoteAccess;
StartupWMClass=TaroMesh
"@
        Write-TextLf (Join-Path $stage "share\taromesh.desktop") $desktopEntry
    } elseif ($WebServer) {
        Copy-Item (Join-Path $bin "web-server") (Join-Path $stage "bin\web-server") -Force
    } else {
        foreach ($name in @("clientd", "client-web") + $ExtraBinaries) {
            $source = Join-Path $bin $name
            if (Test-Path $source) { Copy-Item $source (Join-Path $stage "bin\$name") -Force }
        }
    }

    Copy-LfScript (Join-Path $installerScripts $installerName) (Join-Path $stage "install.sh")
    Copy-LfScript (Join-Path $installerScripts $uninstallerName) (Join-Path $stage "uninstall.sh")
    Write-TextLf (Join-Path $stage "share\config.ini.example") (Get-Content $config -Raw)
    Write-TextLf (Join-Path $stage "VERSION") ($Version + "`n")
    Write-TextLf (Join-Path $stage "ARCH") ($Arch + "`n")

    if (Test-Path (Join-Path $certs "dev-ca.crt")) {
        New-Item -ItemType Directory -Path (Join-Path $stage "certs") -Force | Out-Null
        Copy-Item (Join-Path $certs "dev-ca.crt") (Join-Path $stage "certs\dev-ca.crt") -Force
    }

    if ($Desktop) {
        $readme = @"
TaroMesh Linux 桌面版绿色包（$Version / $Arch）

安装（systemd 发行版，需要 glibc 与图形会话）:
  sudo sh install.sh
  sudo sh $stageName.run
  sudo sh install.sh --user alice --lang=en

默认目录: /opt/taromesh、/etc/taromesh、/var/lib/taromesh
卸载: sudo /opt/taromesh/uninstall.sh [--purge]
这是带远程桌面的 glibc 动态链接包；不要在 musl 系统使用。
服务器节点请使用 taromesh-server-*-linux-*.run / .zip。

绿色包（对应 .zip，与安装器不同布局）：解压后直接运行 ./client-gui，
无需安装；配置在根目录 config.ini，进程在 service/（client、托盘、服务安装器）。
"@
    } elseif ($WebServer) {
        $readme = @"
TaroMesh Web Server 绿色包（$Version / $Arch，musl 静态）

安装（systemd 发行版）:
  sudo sh install.sh
  sudo sh $stageName.run
  sudo sh install.sh --lang=zh

默认目录: /opt/taromesh-web-server、/etc/taromesh-web-server、/var/lib/taromesh-web-server
配置: /etc/taromesh-web-server/config.ini（已存在时不覆盖）
首次启动日志会打印一次随机管理员口令: journalctl -u taromesh-web-server -n 80
默认监听: 0.0.0.0:7080（明文 HTTP；生产建议配置 TLS 或反向代理）
卸载: sudo /opt/taromesh-web-server/uninstall.sh [--purge]

绿色包（对应 .zip）：解压进入顶层目录，直接运行 ./bin/web-server --config config.ini
（数据库/证书/制品目录落在当前绿色目录，不写系统目录）。
"@
    } else {
        $readme = @"
TaroMesh Linux 服务器节点绿色包（$Version / $Arch，musl 静态，无 RDP）

安装（systemd / OpenRC / SysV）:
  sudo sh install.sh
  sudo sh $stageName.run
  sudo sh install.sh --lang=zh

默认目录: /opt/taromesh、/etc/taromesh、/var/lib/taromesh
包含: bin/clientd（组网/发布/中继）与 bin/client-web（Web 管理界面，端口 7081）
控制面请使用单独的 taromesh-web-server-*-linux-*.run / .zip。
卸载: sudo /opt/taromesh/uninstall.sh [--purge]

绿色包（对应 .zip）：解压进入顶层目录，直接运行
  ./bin/clientd --config config.ini --home .
  ./bin/client-web --config config.ini --home .
不写系统目录、不注册服务；组网需 root/TUN 权限。
"@
    }
    Write-TextLf (Join-Path $stage "README.txt") $readme
    if (-not $Desktop) {
        # 非桌面绿色包根目录直接带一份配置（安装器仍只使用 share/ 模板）。
        Copy-Item (Join-Path $stage "share\config.ini.example") (Join-Path $stage "config.ini") -Force
    }

    if ($IsLinux -or $IsMacOS) {
        & chmod +x (Join-Path $stage "install.sh") (Join-Path $stage "uninstall.sh")
        & chmod -R +x (Join-Path $stage "bin")
    }

    $zipFile = Join-Path $out "$stageName.zip"
    $runFile = Join-Path $out "$stageName.run"
    $tarball = Join-Path $stageParent "payload.tar.gz"
    Remove-Item $zipFile, $runFile, $tarball -Force -ErrorAction SilentlyContinue

    Write-Host "== 打包 Linux 安装程序（$pkgKind，$Arch）" -ForegroundColor Cyan
    $tarArgs = @("-czf", $tarball, "-C", $stageParent, $stageName)
    if (((& tar --version 2>&1 | Out-String) -match "GNU tar")) {
        $tarArgs = @("--force-local") + $tarArgs
    }
    & tar @tarArgs
    if ($LASTEXITCODE -ne 0) { throw "tar 打包失败（退出码 $LASTEXITCODE）" }

    # 绿色文件夹 zip：
    # - 桌面版采用与已安装目录/自动更新器一致的根布局（client-gui、service/、
    #   config.ini），因此下载后的 zip 可直接被 updater apply 原子替换；
    # - 节点/Web Server 保持带顶层文件夹的绿色目录，解压即用。
    $zipSource = $stage
    $zipRoot = $stageName
    if ($Desktop) {
        $zipRoot = ""
        $zipSource = Join-Path $stageParent "portable"
        New-Item -ItemType Directory -Path (Join-Path $zipSource "service") -Force | Out-Null
        Copy-Item (Join-Path $stage "bin\client-gui") (Join-Path $zipSource "client-gui") -Force
        foreach ($name in @("client", "service-installer", "taromesh-tray")) {
            $source = Join-Path $stage "bin\$name"
            if (Test-Path $source) { Copy-Item $source (Join-Path $zipSource "service\$name") -Force }
        }
        foreach ($name in @("taromesh-updater", "ipc-probe")) {
            $source = Join-Path $stage "bin\$name"
            if (Test-Path $source) { Copy-Item $source (Join-Path $zipSource $name) -Force }
        }
        # 安装版更新后补回 /opt/taromesh/uninstall.sh 的模板（旧更新器替换
        # 目录时只保留 zip 里的文件，不会保留安装脚本）。
        Copy-LfScript (Join-Path $stage "uninstall.sh") (Join-Path $zipSource "service\TaroMeshUninstall.sh.template")
        Copy-Item (Join-Path $stage "share\config.ini.example") (Join-Path $zipSource "config.ini") -Force
        Copy-Item (Join-Path $stage "README.txt") (Join-Path $zipSource "README.txt") -Force
        if (Test-Path (Join-Path $stage "certs")) {
            Copy-Item (Join-Path $stage "certs") (Join-Path $zipSource "certs") -Recurse -Force
        }
        if ($IsLinux -or $IsMacOS) {
            & chmod +x (Join-Path $zipSource "client-gui") (Join-Path $zipSource "service\client")
        }
    }
    New-ZipFromDirectory -SourceDir $zipSource -ZipPath $zipFile -RootFolderName $zipRoot -UnixModes

    # 自解压 .run = POSIX sh 头 + __TAROMESH_PAYLOAD_BELOW__ + tar.gz 字节。
    $header = @'
#!/bin/sh
# TaroMesh Linux 自解压安装器。
set -eu
marker="__TAROMESH_PAYLOAD_BELOW__"
self="$0"
case "$self" in
  /*) ;;
  *) self="$(pwd)/$self" ;;
esac
line=$(awk -v m="$marker" '$0 == m { print NR + 1; exit }' "$self")
if [ -z "${line:-}" ]; then
  echo "无效的 TaroMesh 安装包：找不到载荷 / Invalid TaroMesh package: payload not found" >&2
  exit 1
fi
tmp=$(mktemp -d "${TMPDIR:-/tmp}/taromesh-install.XXXXXX")
cleanup() { rm -rf "$tmp"; }
trap cleanup EXIT INT TERM
tail -n +"$line" "$self" | tar -xzf - -C "$tmp"
pkg=$(find "$tmp" -maxdepth 2 -name install.sh -type f | head -n 1)
if [ -z "${pkg:-}" ]; then
  echo "无效的 TaroMesh 安装包：缺少 install.sh / Invalid TaroMesh package: install.sh missing" >&2
  exit 1
fi
sh "$(dirname "$pkg")/install.sh" "$@"
# 必须先退出：payload 行之后是 tar.gz 二进制，shell 不能继续把它当脚本解析。
exit $?
'@
    $headerPath = Join-Path $stageParent "run-header.sh"
    Write-TextLf $headerPath ($header + "`n__TAROMESH_PAYLOAD_BELOW__`n")

    $output = [System.IO.File]::Create($runFile)
    try {
        $headerBytes = [System.IO.File]::ReadAllBytes($headerPath)
        $output.Write($headerBytes, 0, $headerBytes.Length)
        $payload = [System.IO.File]::OpenRead($tarball)
        try { $payload.CopyTo($output) } finally { $payload.Dispose() }
    } finally { $output.Dispose() }

    if ($IsLinux -or $IsMacOS) { & chmod +x $runFile }

    $zipSize = (Get-Item $zipFile).Length / 1MB
    $runSize = (Get-Item $runFile).Length / 1MB
    Write-Host ("   {0}（{1:N1} MB）" -f $zipFile, $zipSize) -ForegroundColor Green
    Write-Host ("   {0}（{1:N1} MB）" -f $runFile, $runSize) -ForegroundColor Green
    return [pscustomobject]@{ Zip = $zipFile; Run = $runFile }
}
finally {
    Remove-Item $stageParent -Recurse -Force -ErrorAction SilentlyContinue
}
