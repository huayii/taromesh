#requires -Version 7.0
<#
.SYNOPSIS
  把 Linux 二进制打包成可直接分发的安装程序（tar.gz + 自解压 .run）。

.DESCRIPTION
  静态服务器版（默认）：
    taromesh-<版本>-linux-<架构>/       clientd + client-web + web-server/signal
    install.sh                          依赖/服务/配置，兼容 systemd/OpenRC/SysV
    uninstall.sh                        默认保留配置与数据，--purge 全删

  桌面版（-Desktop）：
    taromesh-desktop-<版本>-linux-<架构>/
      bin/client                        RDP/组网守护进程（glibc 动态）
      bin/client-gui                    Tauri 桌面界面
      bin/service-installer / taromesh-tray
      install.sh                        环境检测 + 按发行版装 GTK/WebKitGTK/XCB/ALSA/FFmpeg
      uninstall.sh
      share/config.ini.example / taromesh.desktop / taromesh.png
      certs/dev-ca.crt

  同时生成 .tar.gz 与自解压 .run（sudo sh xxx.run 或解压后 sudo sh install.sh）。

.EXAMPLE
  pwsh -File scripts/package-linux-installer.ps1 `
    -BinDir dist/linux-static -OutDir dist/linux-static -Arch x86_64

.EXAMPLE
  pwsh -File scripts/package-linux-installer.ps1 -Desktop `
    -BinDir dist/linux -OutDir dist/linux -Arch x86_64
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
    [string]$IconFile = "",
    # 额外放进 bin/ 的二进制名（仅静态服务器版）
    [string[]]$ExtraBinaries = @("web-server", "signal", "client")
)

$ErrorActionPreference = "Stop"
if (-not $Repo) { $Repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path }
$Repo = (Resolve-Path $Repo).Path

function Resolve-RepoPath([string]$Path, [string]$Fallback) {
    $value = if ($Path) { $Path } else { $Fallback }
    if ([System.IO.Path]::IsPathRooted($value)) { return $value }
    return (Join-Path $Repo $value)
}

$bin = Resolve-RepoPath $BinDir "dist\linux-static"
$out = Resolve-RepoPath $OutDir $bin
$config = Resolve-RepoPath $ConfigExample "client-gui\config.default.ini"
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

$installerName = if ($Desktop) { "desktop-install.sh" } else { "install.sh" }
$uninstallerName = if ($Desktop) { "desktop-uninstall.sh" } else { "uninstall.sh" }

if ($Desktop) {
    foreach ($required in @("client", "client-gui", "service-installer", "taromesh-tray")) {
        if (-not (Test-Path (Join-Path $bin $required))) {
            throw "缺少 $bin/$required。请先构建 Linux 桌面版（scripts/build-linux.ps1，非 -Static）。"
        }
    }
} else {
    foreach ($required in @("clientd", "client-web")) {
        if (-not (Test-Path (Join-Path $bin $required))) {
            throw "缺少 $bin/$required。请先运行：pwsh -File scripts/build.ps1 -Platform linux -Static -Package（或 scripts/build-linux.ps1 -Static）"
        }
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
$stageName = if ($Desktop) { "taromesh-desktop-$Version-linux-$Arch" } else { "taromesh-$Version-linux-$Arch" }
$stageParent = Join-Path $env:TEMP ("taromesh-linux-installer-" + [guid]::NewGuid().ToString("N"))
$stage = Join-Path $stageParent $stageName

function Write-TextLf([string]$Path, [string]$Text) {
    $normalized = $Text -replace "`r`n", "`n" -replace "`r", "`n"
    [System.IO.File]::WriteAllText($Path, $normalized, [System.Text.UTF8Encoding]::new($false))
}

function Copy-LfScript([string]$From, [string]$To) {
    $text = Get-Content $From -Raw
    Write-TextLf $To $text
}

try {
    New-Item -ItemType Directory -Path (Join-Path $stage "bin") -Force | Out-Null
    New-Item -ItemType Directory -Path (Join-Path $stage "share") -Force | Out-Null

    if ($Desktop) {
        foreach ($name in @("client", "service-installer", "taromesh-tray", "taromesh-updater", "ipc-probe")) {
            $source = Join-Path $bin $name
            if (Test-Path $source) {
                Copy-Item $source (Join-Path $stage "bin\$name") -Force
            }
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
    } else {
        foreach ($name in @("clientd", "client-web") + $ExtraBinaries) {
            $source = Join-Path $bin $name
            if (Test-Path $source) {
                Copy-Item $source (Join-Path $stage "bin\$name") -Force
            }
        }
    }

    Copy-LfScript (Join-Path $installerScripts $installerName) (Join-Path $stage "install.sh")
    Copy-LfScript (Join-Path $installerScripts $uninstallerName) (Join-Path $stage "uninstall.sh")
    # 配置模板统一 LF，避免 install.sh 的 sed 被 CRLF 影响。
    Write-TextLf (Join-Path $stage "share\config.ini.example") (Get-Content $config -Raw)
    Write-TextLf (Join-Path $stage "VERSION") ($Version + "`n")
    Write-TextLf (Join-Path $stage "ARCH") ($Arch + "`n")

    if (Test-Path (Join-Path $certs "dev-ca.crt")) {
        New-Item -ItemType Directory -Path (Join-Path $stage "certs") -Force | Out-Null
        Copy-Item (Join-Path $certs "dev-ca.crt") (Join-Path $stage "certs\dev-ca.crt") -Force
    }

    if ($Desktop) {
        $readme = @"
TaroMesh Linux 桌面版安装包 / TaroMesh Linux desktop package（$Version / $Arch）

安装 / Install:
  sudo sh install.sh
  sudo sh $stageName.run
  sudo sh install.sh --user alice --lang=en
  sudo sh install.sh --force          # 跳过图形会话检查（无桌面/调试用）
  sudo sh install.sh --skip-deps      # 已自行装好依赖时

默认目录 / Default directories:
  程序 / program    /opt/taromesh（client-gui + bin/client 等）
  配置 / config     /etc/taromesh/config.ini（已存在时不覆盖 / never overwritten）
  数据 / data       /var/lib/taromesh
  桌面入口 / menu   /usr/share/applications/taromesh.desktop

服务 / Service:
  systemd 系统服务 taromesh-daemon-<实例>，以桌面登录用户运行并授予
  CAP_NET_ADMIN/CAP_NET_RAW（组网 + 远程桌面）。
  Runs as the desktop user with CAP_NET_ADMIN/CAP_NET_RAW.

依赖 / Dependencies:
  安装器会先检测发行版/图形会话/glibc，然后按 apt/dnf/yum/zypper/pacman
  自动安装 GTK3/WebKitGTK 4.1/XCB/ALSA/FFmpeg 等运行依赖。
  The installer detects the distro, graphical session and glibc, then installs
  GTK3/WebKitGTK 4.1/XCB/ALSA/FFmpeg runtime packages automatically.

卸载 / Uninstall:
  sudo /opt/taromesh/uninstall.sh            # 保留配置与数据 / keep config+data
  sudo /opt/taromesh/uninstall.sh --purge    # 一并删除 / remove everything

注意 / Notes:
  * 这是 glibc 动态链接包，需要较新的 glibc 和 WebKitGTK 4.1；
    musl 系统（Alpine/OpenWrt）请使用 server static 包。
    This is a glibc package; musl systems should use the static server build.
  * 远程桌面需要目标用户已登录 X11/Wayland 图形会话。
    Remote desktop requires a logged-in X11/Wayland session.
"@
    } else {
        $readme = @"
TaroMesh Linux 安装包 / TaroMesh Linux package（$Version / $Arch）

安装 / Install:
  sudo sh install.sh
  # 单文件安装器 / single-file installer:
  sudo sh $stageName.run
  # 选择界面语言 / choose UI language:
  sudo sh install.sh --lang=zh
  sudo sh install.sh --lang=en

默认目录 / Default directories:
  程序 / program    /opt/taromesh
  配置 / config     /etc/taromesh/config.ini（已存在时不覆盖 / never overwritten）
  数据 / data       /var/lib/taromesh

服务 / Services:
  systemd: taromesh-clientd + taromesh-clientweb
  OpenRC / SysV: 同名 init 脚本（以 root 运行，保证 TUN 权限）
  OpenRC / SysV: same-named init scripts (run as root for TUN access)

卸载 / Uninstall:
  sudo /opt/taromesh/uninstall.sh            # 保留配置与数据 / keep config+data
  sudo /opt/taromesh/uninstall.sh --purge    # 一并删除 / remove everything

说明 / Notes:
  * 二进制为 musl 静态链接，不依赖目标机 GLIBC；
    Binaries are statically linked with musl and do not depend on GLIBC.
  * 安装脚本会按 apt/dnf/yum/zypper/pacman/apk/opkg 自动安装运行依赖；
    The installer uses the distro package manager for runtime dependencies.
  * 绿色运行（直接执行 bin/clientd）不会注册服务，也不会被安装程序
    误判为“已安装”。
    Running bin/clientd directly is a portable copy: no service is registered
    and installers do not treat it as an installed instance.
"@
    }
    Write-TextLf (Join-Path $stage "README.txt") $readme

    # 在 Linux 上构建时保留可执行位；Windows 上没这个语义，用户用 sh 运行。
    if ($IsLinux -or $IsMacOS) {
        & chmod +x (Join-Path $stage "install.sh") (Join-Path $stage "uninstall.sh")
        & chmod -R +x (Join-Path $stage "bin")
        if (Test-Path (Join-Path $stage "client-gui")) {
            & chmod +x (Join-Path $stage "client-gui")
        }
    }

    $tarball = Join-Path $out "$stageName.tar.gz"
    $runFile = Join-Path $out "$stageName.run"
    Remove-Item $tarball, $runFile -Force -ErrorAction SilentlyContinue

    Write-Host "== 打包 Linux 安装程序" -ForegroundColor Cyan
    $tarArgs = @("-czf", $tarball, "-C", $stageParent, $stageName)
    if (((& tar --version 2>&1 | Out-String) -match "GNU tar")) {
        # Git for Windows 的 GNU tar 会把 "C:\..." 当成 rsh 主机名。
        $tarArgs = @("--force-local") + $tarArgs
    }
    & tar @tarArgs
    if ($LASTEXITCODE -ne 0) { throw "tar 打包失败（退出码 $LASTEXITCODE）" }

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
    } finally {
        $output.Dispose()
    }

    if ($IsLinux -or $IsMacOS) {
        & chmod +x $runFile
    }

    $tarSize = (Get-Item $tarball).Length / 1MB
    $runSize = (Get-Item $runFile).Length / 1MB
    Write-Host ("   {0}（{1:N1} MB）" -f $tarball, $tarSize) -ForegroundColor Green
    Write-Host ("   {0}（{1:N1} MB）" -f $runFile, $runSize) -ForegroundColor Green
    return [pscustomobject]@{ TarGz = $tarball; Run = $runFile }
}
finally {
    Remove-Item $stageParent -Recurse -Force -ErrorAction SilentlyContinue
}
