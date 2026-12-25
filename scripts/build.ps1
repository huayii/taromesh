#requires -Version 7.0
<#
.SYNOPSIS
  TaroMesh 统一构建脚本：按平台和组件构建 client / web-server / client-gui。

.DESCRIPTION
  这个脚本只负责“构建”，不启动服务、不修改系统服务配置。

  默认按当前主机平台构建全部桌面组件：
    pwsh -File scripts/build.ps1

  只构建某几个组件：
    pwsh -File scripts/build.ps1 -Components client,web-server
    pwsh -File scripts/build.ps1 -Components client-gui
    pwsh -File scripts/build.ps1 -Components servers

  构建到 dist/<platform>/（-Package 额外产出安装程序）：
    pwsh -File scripts/build.ps1 -Components all -Package
    # Windows -> dist/windows/TaroMesh-Setup-<版本>-<x64|arm64>.exe + 绿色 zip
    # Linux 静态 -> dist/linux-static/taromesh-{server,web-server}-...-<arch>.run + .zip

  只检查工具链、不编译：
    pwsh -File scripts/build.ps1 -CheckOnly

  Linux 静态服务器版（musl、无 RDP、clientd + client-web）：
    pwsh -File scripts/build.ps1 -Platform linux -Static -Package
    # Windows 开发机通过 SSH 构建：.\scripts\build-linux.ps1 -Static

   macOS dmg package (NE signed, copied to dist/macos/):
     pwsh -File scripts/build.ps1 -Platform macos -Package
     # Delegates to scripts/build.macos-app.sh; -Mode debug uses dev signing.
     # Without -Package only binaries/GUI are built, no dmg is produced.
     # Signing: -TeamId / -MacSignIdentity / -MacAppProfile / -MacNeProfile
     # (or TAROMESH_TEAM_ID / TAROMESH_SIGN_IDENTITY / TAROMESH_APP_PROFILE_FILE /
     # TAROMESH_NE_PROFILE_FILE env vars); TAROMESH_KEYCHAIN_PASSWORD unlocks the Mac keychain.

   iOS real-device build + install to connected iPad/iPhone (from Windows via SSH):
     pwsh -File scripts/build.ps1 -Platform ios -Device -Install -TeamId <TEAM> `
       -IosDevice <UDID> -IosSignIdentity <SHA1> -IosAppProfile <APP_UUID> -IosNeProfile <NE_UUID>
     # Requires TAROMESH_KEYCHAIN_PASSWORD. Without -Device builds for the simulator.

.NOTES
  需要 PowerShell 7+。Windows 的 Windows PowerShell 5.1 不支持本脚本使用的
  $IsWindows / $IsLinux / $IsMacOS，请使用 pwsh.exe。

  跨平台原生构建原则：
    Windows  在 Windows 上构建
    Linux    在 Linux 上构建（Windows 可用 scripts/build-linux.ps1 通过 SSH）
    macOS    在 macOS 上构建
    Android  实验性，需要 Android SDK/NDK 和 Tauri Android 初始化
    iOS      原生 SwiftUI 工程（ios/xcode-ios），通过 scripts/build.ios.sh
             在 macOS 上构建（开发机经 SSH 驱动；模拟器构建免签名）

  当前 Rust 守护进程/服务端仍以桌面平台为主；Android 走 Tauri 移动端，
  iOS 走原生 Xcode 工程（Rust 编译为静态库 libclient.a 供 NE 链接）。
#>
[CmdletBinding()]
param(
    [ValidateSet("host", "windows", "linux", "macos", "android", "ios")]
    [string]$Platform = "host",

    # 可写 "all" 或逗号分隔：client,client-gui,web-server,web-ui
    [string[]]$Components = @("all"),

    [ValidateSet("release", "debug")]
    [string]$Mode = "release",

    # 构建后运行 cargo 全量测试
    [switch]$Test,

    # 把已构建的可执行文件复制到 dist/<platform>/
    [switch]$Package,

    # 只检查工具链/依赖，不执行编译
    [switch]$CheckOnly,

    # 跳过 pnpm install（依赖已经安装时使用）
    [switch]$SkipInstall,

    # 跳过 web/app 构建（web/dist 必须已存在）
    [switch]$SkipWebUi,

    # 只打印将执行的命令，不真正执行
    [switch]$DryRun,

    # 自定义输出目录；相对路径以仓库根目录为基准
    [string]$OutputDir = "",

    # Rust target triple，例如 x86_64-pc-windows-msvc / aarch64-unknown-linux-gnu
    [string]$TargetTriple = "",

    # cargo 并行任务数，0 = 交给 cargo 决定
    [int]$Jobs = 0,

    # iOS：构建后自动安装到模拟器并截图（仅 --Platform ios）
    # Android：构建后安装到设备/模拟器（配合 -AndroidDevice/-Launch/-Verify）
    [switch]$Install,

    # Android：目标设备序列号（ip:5555 会自动 adb connect）
    [string]$AndroidDevice = "",

    # Android：安装后启动应用
    [switch]$Launch,

    # Android：安装后校验进程并回传 logcat
    [switch]$Verify,

    # iOS：真机构建（需要 iOS Development profile，仅 --Platform ios）
    [switch]$Device,

    # 以下签名参数可选；不传时沿用同名环境变量（见 scripts/build.ios.sh / package.macos.sh）。
    # TeamId -> TAROMESH_TEAM_ID（macOS 打包与 iOS 真机共用）
    [string]$TeamId = "",
    # macOS Developer ID 打包（配合 -Package）
    [string]$MacSignIdentity = "",
    [string]$MacAppProfile = "",
    [string]$MacNeProfile = "",
    # iOS 真机签名与安装
    [string]$IosDevice = "",
    [string]$IosSignIdentity = "",
    [string]$IosAppProfile = "",
    [string]$IosNeProfile = "",

    # Linux 静态版（musl）：产出不依赖目标机 GLIBC 的 clientd + client-web
    # （以及纯服务端的 web-server / signal）。
    #
    # - 关闭默认的 `rdp` feature（不链接 libxcb/libasound，也不需要桌面环境）；
    # - 启用 `server,web-ui`：clientd 仍内嵌 TURN/HTTP 发布，client-web 是
    #   独立的管理界面进程（停它不影响 clientd 的数据面）；
    # - web-server / signal 同样静态链接，按 AGENTS.md 的服务端发布要求；
    # - 目标 triple 固定为 x86_64-unknown-linux-musl（可用 -TargetTriple 覆盖）。
    [switch]$Static
)

$ErrorActionPreference = "Stop"

$repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $repo

# 显式参数映射到子脚本读取的环境变量；空参数不覆盖调用方已有环境。
if ($TeamId) { $env:TAROMESH_TEAM_ID = $TeamId }
if ($MacSignIdentity) { $env:TAROMESH_SIGN_IDENTITY = $MacSignIdentity }
if ($MacAppProfile) { $env:TAROMESH_APP_PROFILE_FILE = $MacAppProfile }
if ($MacNeProfile) { $env:TAROMESH_NE_PROFILE_FILE = $MacNeProfile }
if ($IosDevice) { $env:TAROMESH_IOS_DEVICE = $IosDevice }
if ($IosSignIdentity) { $env:TAROMESH_IOS_SIGN_IDENTITY = $IosSignIdentity }
if ($IosAppProfile) { $env:TAROMESH_IOS_APP_PROFILE = $IosAppProfile }
if ($IosNeProfile) { $env:TAROMESH_IOS_NE_PROFILE = $IosNeProfile }

# 版本号单一真源：把根 Cargo.toml 的版本同步到 Tauri/package/About 等非 Rust
# 清单（node 缺失时告警但继续——纯 Rust 构建不依赖它）。
if (Get-Command node -ErrorAction SilentlyContinue) {
    & node (Join-Path $repo 'scripts/sync-version.mjs')
    if ($LASTEXITCODE -ne 0) { throw 'sync-version 失败' }
} else {
    Write-Warning '未找到 node，跳过版本号同步（非 Rust 清单版本可能漂移）'
}

if ($Static) {
    if ([string]::IsNullOrWhiteSpace($TargetTriple)) {
        # 默认跟随构建机架构：x64 构建机出 x86_64 musl，arm64 构建机出 aarch64 musl。
        $hostArch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
        $TargetTriple = if ($hostArch -eq "Arm64") {
            "aarch64-unknown-linux-musl"
        } else {
            "x86_64-unknown-linux-musl"
        }
    }
    if (-not $TargetTriple.Contains("musl")) {
        Write-Host "构建失败：-Static 需要 musl target（当前 -TargetTriple=$TargetTriple）。" -ForegroundColor Red
        exit 1
    }
}

function Write-Section([string]$Text) {
    Write-Host ""
    Write-Host "== $Text" -ForegroundColor Cyan
}

function Write-Hint([string]$Text) {
    Write-Host "   $Text" -ForegroundColor DarkGray
}

function Fail([string]$Message, [string[]]$Hints = @()) {
    Write-Host ""
    Write-Host "构建失败：$Message" -ForegroundColor Red
    foreach ($hint in $Hints) {
        Write-Host "  - $hint" -ForegroundColor Yellow
    }
    exit 1
}

function Require-Command([string]$Name, [string]$Hint) {
    if (-not (Get-Command $Name -ErrorAction SilentlyContinue)) {
        Fail "缺少命令 '$Name'。" @($Hint)
    }
}

function Invoke-Tool {
    param(
        [Parameter(Mandatory = $true)][string]$Exe,
        [Parameter(Mandatory = $true)][string[]]$Arguments,
        [Parameter(Mandatory = $true)][string]$Step,
        [string[]]$Hints = @()
    )
    $display = "$Exe $($Arguments -join ' ')"
    Write-Host "  > $display" -ForegroundColor DarkGray
    if ($DryRun) {
        return
    }
    & $Exe @Arguments
    if ($LASTEXITCODE -ne 0) {
        Fail "$Step（退出码 $LASTEXITCODE）：$display" $Hints
    }
}

function Resolve-HostPlatform {
    if ($IsWindows) { return "windows" }
    if ($IsLinux) { return "linux" }
    if ($IsMacOS) { return "macos" }
    Fail "无法识别当前操作系统。" @("支持 Windows、Linux、macOS；请用 PowerShell 7 运行。")
}

function Resolve-PlatformAndComponents {
    $resolvedPlatform = if ($Platform -eq "host") { Resolve-HostPlatform } else { $Platform }
    $hostPlatform = Resolve-HostPlatform

    if ($Static) {
        if ($resolvedPlatform -ne "linux") {
            Fail "-Static 只适用于 Linux（当前目标平台：$resolvedPlatform）。" @(
                "用法：pwsh -File scripts/build.ps1 -Platform linux -Static -Package"
            )
        }
        if ($hostPlatform -ne "linux") {
            Fail "静态 musl 构建需要 Linux 主机（当前主机：$hostPlatform）。" @(
                "Windows 开发机请用：.\scripts\build-linux.ps1 -Static"
            )
        }
    }

    $raw = ($Components | ForEach-Object { $_ -split "[,\s;]+" }) |
        Where-Object { $_ -and $_.Trim().Length -gt 0 } |
        ForEach-Object { $_.Trim().ToLowerInvariant() }

    $map = @{
        all      = @("client", "client-gui", "web-server")
        desktop  = @("client", "client-gui")
        servers  = @("web-server")
        server   = @("web-server")
        web      = @("web-server")
        gui      = @("client-gui")
        daemon   = @("client")
    }
    $selected = New-Object System.Collections.Generic.List[string]
    foreach ($item in $raw) {
        if ($resolvedPlatform -in @("android", "ios") -and $item -eq "all") {
            if (-not $selected.Contains("client-gui")) { $selected.Add("client-gui") }
        } elseif ($map.ContainsKey($item)) {
            foreach ($value in $map[$item]) {
                if (-not $selected.Contains($value)) { $selected.Add($value) }
            }
        } elseif ($item -in @("client", "client-gui", "web-server", "web-ui")) {
            if (-not $selected.Contains($item)) { $selected.Add($item) }
        } else {
            Fail "未知组件 '$item'。" @(
                "可用组件：all, desktop, servers, client, client-gui, web-server, web-ui",
                "也可以写逗号分隔列表，例如 -Components client,web-server"
            )
        }
    }
    if ($selected.Count -eq 0) {
        Fail "没有选择任何组件。" @("使用 -Components all 构建全部桌面组件。")
    }

    if ($Static) {
        # 静态服务器版固定产出两个进程；与 -Components 无关（GUI/服务端
        # 二进制是 glibc 构建，不在这个目标的范围内）。
        $selected.Clear()
        $selected.Add("client")
        $selected.Add("client-web")
    }

    if ($resolvedPlatform -in @("android", "ios")) {
        # 移动端目前没有 client 守护进程的构建链，Tauri 移动端只构建 GUI。
        if ($selected -contains "all") { $selected.Clear(); $selected.Add("client-gui") }
        $unsupported = @($selected | Where-Object { $_ -ne "client-gui" })
        if ($unsupported.Count -gt 0) {
            Fail "移动端当前只支持 client-gui，不能构建：$($unsupported -join ', ')。" @(
                "移动端守护进程需要单独适配 TUN fd、系统服务与安装流程。",
                "先用 -Components client-gui 构建 Tauri 移动端。"
            )
        }
    }

    if ($resolvedPlatform -notin @("android", "ios") -and
        $resolvedPlatform -ne $hostPlatform -and -not $TargetTriple) {
        $hint = if ($resolvedPlatform -eq "linux" -and $hostPlatform -eq "windows") {
            "Windows 上构建 Linux 请使用 scripts/build-linux.ps1（SSH 到 Linux 主机），或在 Linux/WSL 中原生运行本脚本。"
        } else {
            "本脚本不做隐式交叉编译；请在目标平台原生运行，或显式提供 -TargetTriple（仅 Rust 组件）。"
        }
        Fail "当前主机是 $hostPlatform，不能直接构建 $resolvedPlatform。" @($hint)
    }

    if ($resolvedPlatform -ne $hostPlatform -and ($selected -contains "client-gui")) {
        Fail "client-gui 需要在目标桌面平台原生构建。" @(
            "Windows GUI 在 Windows 构建；Linux GUI 在 Linux 构建；macOS GUI 在 macOS 构建。"
        )
    }

    return [pscustomobject]@{
        Platform  = $resolvedPlatform
        Host      = $hostPlatform
        Components = @($selected)
        Static    = [bool]$Static
    }
}

function Test-PlatformDependencies($plan) {
    $p = $plan.Platform
    $components = $plan.Components
    $needsRust = @($components | Where-Object { $_ -in @("client", "client-gui", "web-server") }).Count -gt 0
    $needsFrontend = @($components | Where-Object { $_ -in @("client-gui", "web-server", "web-ui") }).Count -gt 0

    if ($Static) {
        Require-Command "rustup" "安装 Rust：https://rustup.rs/"
        Require-Command "musl-gcc" "安装 musl 交叉工具链：sudo apt-get install -y musl-tools"
        Require-Command "node" "安装 Node.js 20+（构建 client-web 内嵌的 SPA）"
        Require-Command "pnpm" "安装 pnpm 9+：corepack enable && corepack prepare pnpm@latest --activate"
        $installedTargets = (& rustup target list --installed 2>&1 | Out-String)
        if ($installedTargets -notmatch [regex]::Escape($TargetTriple)) {
            Fail "未安装 Rust target：$TargetTriple" @(
                "执行：rustup target add $TargetTriple",
                "静态 musl 链接还需要：sudo apt-get install -y musl-tools"
            )
        }
        # 静态构建关闭 rdp，不检查 libxcb/libasound/GTK。
        return
    }

    if ($needsRust) {
        Require-Command "cargo" "安装 Rust 稳定版：https://rustup.rs/（Windows 选择 MSVC toolchain）"
        Require-Command "rustc" "rustup 安装后确认 %USERPROFILE%\\.cargo\\bin 已在 PATH。"
    }
    if ($needsFrontend) {
        Require-Command "node" "安装 Node.js 20+：https://nodejs.org/"
        Require-Command "pnpm" "安装 pnpm 9+：corepack enable && corepack prepare pnpm@latest --activate"
    }

    switch ($p) {
        "windows" {
            if ($needsRust) {
                $rustHost = (& rustc -vV 2>$null | Select-String -Pattern "^host:").Line
                if ($rustHost -notmatch "msvc") {
                    Fail "当前 Rust 不是 MSVC toolchain（$rustHost）。" @(
                        "Windows 推荐：rustup default stable-msvc",
                        "安装 Visual Studio Build Tools 的「使用 C++ 的桌面开发」工作负载（含 Windows SDK）。"
                    )
                }
            }
        }
        "linux" {
            if ($needsRust -and ($components -contains "client")) {
                Require-Command "pkg-config" "安装：sudo apt install pkg-config"
                foreach ($pkg in @("alsa", "xcb", "xcb-shm", "xcb-randr", "xkbcommon")) {
                    & pkg-config --exists $pkg
                    if ($LASTEXITCODE -ne 0) {
                        Fail "缺少 RDP 系统依赖：$pkg" @(
                            "Ubuntu/Debian 参考：sudo bash scripts/linux-rdp-deps.sh",
                            "或手动安装 libasound2-dev libxcb1-dev libxcb-shm0-dev libxcb-randr0-dev libxkbcommon-dev。",
                            "非 JPEG 编码和摄像头还需要 ffmpeg 在 PATH 中。"
                        )
                    }
                }
                if (-not (Get-Command "ffmpeg" -ErrorAction SilentlyContinue)) {
                    Write-Hint "未找到 ffmpeg：H.264/VP8/VP9/AV1 与摄像头会回退/不可用，JPEG 仍可用。"
                }
            }
            if ($needsFrontend -and ($components -contains "client-gui")) {
                Require-Command "pkg-config" "安装：sudo apt install pkg-config"
                foreach ($pkg in @("gtk+-3.0", "webkit2gtk-4.1")) {
                    & pkg-config --exists $pkg
                    if ($LASTEXITCODE -ne 0) {
                        Fail "缺少 GUI 系统依赖：$pkg" @(
                            "Ubuntu/Debian 参考：",
                            "sudo apt install build-essential pkg-config libssl-dev libgtk-3-dev libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev patchelf",
                            "其他发行版请安装对应的 GTK3/WebKitGTK 4.1 开发包。"
                        )
                    }
                }
            }
        }
        "macos" {
            if ($needsRust -and $components -contains "client-gui") {
                Require-Command "xcode-select" "安装 Xcode Command Line Tools：xcode-select --install"
            }
        }
        "android" {
            Require-Command "java" "安装 JDK 17，并设置 JAVA_HOME。"
            if (-not $env:ANDROID_HOME -and -not $env:ANDROID_SDK_ROOT) {
                Fail "Android 构建需要 ANDROID_HOME 或 ANDROID_SDK_ROOT。" @(
                    "安装 Android Studio / Android SDK 与 NDK，设置 ANDROID_HOME。",
                    "还需要 rustup target add aarch64-linux-android 等 Android target，以及 Tauri Android 初始化。"
                )
            }
            if (-not (Test-Path (Join-Path $repo "client-gui/src-tauri/gen/android"))) {
                Fail "尚未初始化 Tauri Android 工程。" @(
                    "执行：pnpm --dir client-gui tauri android init",
                    "然后重新运行本脚本。"
                )
            }
        }
        "ios" {
            if (-not $IsMacOS) {
                Fail "iOS 只能在 macOS 上构建。" @("需要 Xcode、Xcode Command Line Tools 和 CocoaPods。")
            }
            Require-Command "xcodebuild" "安装完整 Xcode，并执行 sudo xcode-select -s /Applications/Xcode.app"
            if (-not (Test-Path (Join-Path $repo "ios/xcode-ios/project.yml"))) {
                Fail "未找到 iOS 工程定义 ios/xcode-ios/project.yml。" @(
                    "iOS 端是原生 SwiftUI 工程（xcodegen 生成），不是 Tauri 工程。",
                    "请确认仓库完整；构建入口：bash scripts/build.ios.sh"
                )
            }
        }
    }
}

function Get-CargoTargetArgs {
    $args = @()
    if ($Mode -eq "release") { $args += "--release" }
    if ($TargetTriple) { $args += @("--target", $TargetTriple) }
    if ($Jobs -gt 0) { $args += @("--jobs", "$Jobs") }
    return $args
}

function Get-CargoArtifactDir {
    $root = if ($TargetTriple) { Join-Path $repo "target/$TargetTriple" } else { Join-Path $repo "target" }
    return (Join-Path $root $Mode)
}

function Get-TauriArtifactDir($plan) {
    $root = Join-Path $repo "client-gui/src-tauri/target"
    if ($TargetTriple) { $root = Join-Path $root $TargetTriple }
    $tauriMode = if ($Mode -eq "release") { "release" } else { "debug" }
    return (Join-Path $root $tauriMode)
}

$script:WebUiReady = $false

function Ensure-WebUi {
    if ($script:WebUiReady) { return }
    $dist = Join-Path $repo "web/dist/index.html"
    if ($SkipWebUi) {
        if (-not (Test-Path $dist)) {
            Fail "web/dist/index.html 不存在，但使用了 -SkipWebUi。" @(
                "去掉 -SkipWebUi 让脚本构建 web/app，或先执行：pnpm --dir web/app build"
            )
        }
        Write-Hint "跳过 web/app 构建，使用已有 web/dist。"
        $script:WebUiReady = $true
        return
    }

    Write-Section "构建 Web 管理端（web/app）"
    if (-not $SkipInstall) {
        Invoke-Tool "pnpm" @("--dir", "web/app", "install", "--frozen-lockfile") "安装 web/app 依赖" @(
            "检查网络与 pnpm registry；国内网络可先配置 npm/pnpm 镜像。",
            "如果 lockfile 与 package.json 不一致，请先在 web/app 执行 pnpm install 更新 lockfile。"
        )
    }
    Invoke-Tool "pnpm" @("--dir", "web/app", "build") "构建 web/app" @(
        "查看上方 vite/TypeScript 报错；web-server 会把 web/dist 嵌入二进制。"
    )
    if ($DryRun) {
        $script:WebUiReady = $true
        return
    }
    if (-not (Test-Path $dist)) {
        Fail "web/app 构建结束但 web/dist/index.html 仍不存在。" @("检查 web/app/vite.config.ts 的 outDir 配置。")
    }
    $script:WebUiReady = $true
}

# 静态服务器版的内嵌 SPA：`client-gui/ui-dist`（不是 `web/dist`）。
function Ensure-ClientWebUi {
    $dist = Join-Path $repo "client-gui/ui-dist/index.html"
    $needBuild = -not (Test-Path $dist)
    if (-not $needBuild) {
        $distTime = (Get-Item $dist).LastWriteTimeUtc
        $newer = Get-ChildItem (Join-Path $repo "client-gui/src") -Recurse -File |
            Where-Object { $_.LastWriteTimeUtc -gt $distTime } | Select-Object -First 1
        if ($newer) { $needBuild = $true }
    }
    if (-not $needBuild) {
        Write-Hint "client-gui/ui-dist 已是最新。"
        return
    }
    Write-Section "构建 client-web 内嵌前端（client-gui/ui-dist）"
    if (-not $SkipInstall) {
        Invoke-Tool "pnpm" @("--dir", "client-gui", "install", "--frozen-lockfile") "安装 client-gui 依赖" @(
            "检查网络与 pnpm registry；国内网络可先配置镜像。"
        )
    }
    Invoke-Tool "pnpm" @("--dir", "client-gui", "build") "构建 client-gui/ui-dist" @(
        "查看上方 tsc/vite 报错。"
    )
    if (-not $DryRun -and -not (Test-Path $dist)) {
        Fail "前端构建结束但 client-gui/ui-dist/index.html 仍不存在。" @("检查 client-gui/vite.config.ts 的 outDir。")
    }
}

# Linux 静态服务器版：musl + 无 RDP + clientd/client-web 双进程。
function Build-StaticLinux {
    Ensure-ClientWebUi
    # web-server 用 rust-embed 把 web/dist 编进二进制（与 build-linux.ps1 一致）。
    Ensure-WebUi
    Write-Section "构建 Linux 静态版（$TargetTriple，无 RDP）"
    $args = @("build", "--locked") + (Get-CargoTargetArgs) + @(
        "--no-default-features",
        "--features", "server,web-ui",
        "-p", "client",
        "--bin", "clientd",
        "--bin", "client-web"
    )
    Invoke-Tool "cargo" $args "cargo build（musl 静态）" @(
        "确认已安装 target：rustup target add $TargetTriple",
        "ring / libsqlite3-sys 的 C 代码需要 musl-gcc（sudo apt-get install -y musl-tools）。",
        "musl 是静态链接：目标机不需要 GLIBC，也不再依赖 libxcb/libasound。"
    )
    # web-server / signal 是纯服务端 crate，按同样的 musl target 全静态链接。
    # Signal 仅存在于内部仓库（开源导出树被移除）；不存在时只构建 web-server。
    $serverPackages = @("-p", "web-server")
    if (Test-Path (Join-Path $repo "crates/signal/Cargo.toml")) {
        $serverPackages += @("-p", "signal")
    }
    $serverArgs = @("build", "--locked") + (Get-CargoTargetArgs) + $serverPackages
    Invoke-Tool "cargo" $serverArgs "cargo build（web-server/signal musl 静态）" @(
        "web-server/signal 无 rdp 依赖；失败时检查 target 与 musl-gcc。"
    )
}

function Build-RustComponents($plan) {
    if ($plan.Static) {
        Build-StaticLinux
        return
    }
    $rust = @($plan.Components | Where-Object { $_ -in @("client", "web-server") })
    if ($rust.Count -eq 0) { return }

    if ($rust -contains "web-server") {
        Ensure-WebUi
    }

    $packages = @()
    foreach ($component in $rust) { $packages += @("-p", $component) }
    $args = @("build", "--locked") + (Get-CargoTargetArgs) + $packages
    Write-Section "构建 Rust 组件：$($rust -join ', ')"
    Invoke-Tool "cargo" $args "cargo build" @(
        "先确认 rustup target 已安装（cargo build --target ... 需要对应 target）。",
        "Linux 下 libsqlite3/openssl 等系统库缺失时，安装对应的 -dev 包。",
        "Windows 下缺少 cl.exe 时安装 VS Build Tools C++ 工作负载。"
    )

    # clientd 是独立 bin，且带 `required-features = ["server"]`，不会被
    # 上面的默认 `-p client` 构建带上。服务器绿色包/服务器安装器都依赖它，
    # 所有含 client 组件的构建都显式产出。
    if ($rust -contains "client") {
        Write-Section "构建 clientd（server feature）"
        $clientdArgs = @("build", "--locked") + (Get-CargoTargetArgs) + @(
            "-p", "client", "--features", "server", "--bin", "clientd"
        )
        Invoke-Tool "cargo" $clientdArgs "cargo build clientd" @(
            "clientd 依赖 turn-server；若 crates.io 拉取失败，检查网络/镜像配置。",
            "Linux 构建需要 CMake/Perl（turn-server 依赖链）与常规 C 工具链。"
        )

        # 自动更新器单独构建（`update` feature 拉 reqwest/zip）。刻意不与上面的
        # client/clientd 一起构建：避免把更新相关的网络/解压依赖链接进守护进程
        # 二进制（体积与依赖面）。只有这个独立进程需要它们。
        Write-Section "构建 taromesh-updater（update feature）"
        $updaterArgs = @("build", "--locked") + (Get-CargoTargetArgs) + @(
            "-p", "client", "--features", "update", "--bin", "taromesh-updater"
        )
        Invoke-Tool "cargo" $updaterArgs "cargo build taromesh-updater" @(
            "taromesh-updater 需要 reqwest/zip；首次构建会下载依赖。"
        )
    }
}

function Build-TauriComponent($plan) {
    if (-not ($plan.Components -contains "client-gui")) { return }

    Write-Section "构建 client-gui（Tauri）"
    if (-not $SkipInstall) {
        Invoke-Tool "pnpm" @("--dir", "client-gui", "install", "--frozen-lockfile") "安装 client-gui 依赖" @(
            "检查 client-gui/pnpm-lock.yaml 与 package.json 是否一致。"
        )
    }

    $tauriArgs = @("--dir", "client-gui", "tauri")
    switch ($plan.Platform) {
        "android" {
            $tauriArgs += @("android", "build")
            if ($Mode -eq "debug") { $tauriArgs += "--debug" }
            Write-Hint "Android 为实验性构建；需要 Android SDK/NDK、Java 17 与 tauri android init。"
        }
        "ios" {
            # iOS 端不是 Tauri 工程：使用原生 Xcode 工程 ios/xcode-ios。
            # 真正的一键闭环在 scripts/build.ios.sh（本脚本已在平台分发处转发）。
            Fail "iOS 不支持 Tauri 构建路径。" @(
                "请使用：bash scripts/build.ios.sh（或 pwsh -File scripts/build.ps1 -Platform ios）",
                "iOS 工程定义：ios/xcode-ios/project.yml（xcodegen 生成）"
            )
        }
        default {
            $tauriArgs += @("build", "--no-bundle")
            if ($Mode -eq "debug") { $tauriArgs += "--debug" }
            if ($TargetTriple) { $tauriArgs += @("--target", $TargetTriple) }
        }
    }
    Invoke-Tool "pnpm" $tauriArgs "构建 client-gui" @(
        "Linux 需要 GTK3/WebKitGTK 4.1/appindicator/rsvg 开发包和 patchelf。",
        "Windows 需要 WebView2 Runtime 与 MSVC C++ 工具链。",
        "macOS 需要 Xcode Command Line Tools。",
        "若 Tauri 报 frontendDist 不存在，先检查 client-gui 的 pnpm build 是否成功。"
    )
}

function Run-Tests($plan) {
    if (-not $Test) { return }
    if ($plan.Static) {
        # 静态目标只测它与实际产出的 feature 组合；workspace 全量测试会
        # 打开默认的 rdp feature，需要 libxcb/libasound，与静态版无关。
        Write-Section "运行静态构建测试（server + web-ui，无 RDP）"
        $args = @("test", "-p", "client", "--no-default-features", "--features", "server,web-ui")
        if ($TargetTriple) { $args += @("--target", $TargetTriple) }
        $args += @("--", "--test-threads=4")
        Invoke-Tool "cargo" $args "cargo test（静态版）" @(
            "musl 测试二进制在本机静态链接运行；失败项见上方。"
        )
        return
    }
    if (-not (@($plan.Components | Where-Object { $_ -in @("client", "web-server") }).Count -gt 0)) {
        Write-Hint "没有 Rust 组件，跳过 cargo test。"
        return
    }
    if (-not $DryRun -and -not (Test-Path (Join-Path $repo "web/dist/index.html"))) {
        Ensure-WebUi
    }
    Write-Section "运行 Rust 全量测试"
    $args = @("test", "--workspace", "--no-fail-fast")
    if ($TargetTriple) { $args += @("--target", $TargetTriple) }
    $args += @("--", "--test-threads=4")
    Invoke-Tool "cargo" $args "cargo test" @(
        "先解决编译错误；测试失败项会在上方列出。",
        "Windows 上 WireGuard TUN 权限相关测试可能需要管理员权限。"
    )

    # clientd 的 server feature 有独立的 HTTP/TURN/mux 测试，普通
    # workspace 测试不会编译它们；这里显式补跑一遍。
    $serverArgs = @("test", "-p", "client", "--features", "server")
    if ($TargetTriple) { $serverArgs += @("--target", $TargetTriple) }
    $serverArgs += @("--", "--test-threads=4")
    Invoke-Tool "cargo" $serverArgs "cargo test (server feature)" @(
        "server feature 构建失败时检查 turn-server 依赖或 CMake/Perl 工具链。",
        "HTTP/TURN/mux 单测失败会在这里列出。"
    )
}

function Get-RepoVersion {
    $cargoToml = Get-Content (Join-Path $repo "Cargo.toml") -Raw
    if ($cargoToml -match '(?m)^version = "([^"]+)"') {
        return $Matches[1]
    }
    return "0.0.0"
}

function Get-TargetArch([string]$Triple) {
    if ($Triple -match "aarch64|arm64") { return "aarch64" }
    if ($Triple -match "armv7|arm-") { return "armv7" }
    return "x86_64"
}

function Package-WindowsInstaller($plan, [string]$OutDir) {
    if (-not ($plan.Components -contains "client-gui")) { return }
    if (-not ($plan.Components -contains "client")) {
        Write-Hint "未构建 client 守护进程，跳过 Windows 安装程序（安装包需要守护进程/服务）。"
        return
    }
    $version = Get-RepoVersion
    $windowsArch = if ($TargetTriple -match "aarch64|arm64") {
        "arm64"
    } elseif (-not $TargetTriple -and [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString() -eq "Arm64") {
        "arm64"
    } else {
        "x64"
    }
    Write-Section "生成 Windows 安装程序（NSIS）"
    Invoke-Tool "pwsh" @(
        "-NoProfile", "-File", (Join-Path $repo "scripts/package-windows-installer.ps1"),
        "-Repo", $repo,
        "-CargoDir", (Get-CargoArtifactDir),
        "-TauriDir", (Get-TauriArtifactDir $plan),
        "-OutDir", $OutDir,
        "-Version", $version,
        "-Arch", $windowsArch,
        "-Mode", $Mode
    ) "生成 Windows 安装程序" @(
        "需要 NSIS（Tauri 构建过 Windows 包时通常在 %LOCALAPPDATA%\\tauri\\NSIS）。",
        "安装包要求 client-gui/client/service-installer/taromesh-tray/taromesh-updater/wintun.dll 都已构建。"
    )
}

function Package-LinuxInstaller($plan, [string]$OutDir) {
    if (-not $plan.Static) { return }
    $version = Get-RepoVersion
    $arch = Get-TargetArch $(if ($TargetTriple) { $TargetTriple } else { "x86_64" })
    Write-Section "生成 Linux 安装程序（tar.gz + 自解压 .run）"
    Invoke-Tool "pwsh" @(
        "-NoProfile", "-File", (Join-Path $repo "scripts/package-linux-installer.ps1"),
        "-Repo", $repo,
        "-BinDir", $OutDir,
        "-OutDir", $OutDir,
        "-Version", $version,
        "-Arch", $arch
    ) "生成 Linux 安装程序" @(
        "安装脚本兼容 systemd/OpenRC/SysV，并按发行版包管理器安装依赖。"
    )
}

function Package-LinuxWebServerInstaller($plan, [string]$OutDir) {
    if (-not $plan.Static) { return }
    $version = Get-RepoVersion
    $arch = Get-TargetArch $(if ($TargetTriple) { $TargetTriple } else { "x86_64" })
    Write-Section "生成 Web Server 安装程序（musl 静态，tar.gz 载荷 + zip）"
    Invoke-Tool "pwsh" @(
        "-NoProfile", "-File", (Join-Path $repo "scripts/package-linux-installer.ps1"),
        "-WebServer",
        "-Repo", $repo,
        "-BinDir", $OutDir,
        "-OutDir", $OutDir,
        "-Version", $version,
        "-Arch", $arch
    ) "生成 Web Server 安装程序" @(
        "需要 musl 静态 web-server；安装脚本使用 systemd。"
    )
}

function Package-LinuxDesktopInstaller($plan, [string]$OutDir) {
    if ($plan.Static) { return }
    if ($plan.Platform -ne "linux") { return }
    if (-not ($plan.Components -contains "client-gui")) { return }
    if (-not ($plan.Components -contains "client")) {
        Write-Hint "未构建 client 守护进程，跳过 Linux 桌面安装程序。"
        return
    }
    $version = Get-RepoVersion
    $arch = Get-TargetArch $(if ($TargetTriple) {
        $TargetTriple
    } else {
        [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
    })
    Write-Section "生成 Linux 桌面版安装程序（含 RDP/GTK 依赖检测）"
    Invoke-Tool "pwsh" @(
        "-NoProfile", "-File", (Join-Path $repo "scripts/package-linux-installer.ps1"),
        "-Desktop",
        "-Repo", $repo,
        "-BinDir", $OutDir,
        "-OutDir", $OutDir,
        "-Version", $version,
        "-Arch", $arch
    ) "生成 Linux 桌面版安装程序" @(
        "桌面版需要 client-gui/client/service-installer/taromesh-tray/taromesh-updater 都已构建。",
        "安装时会检测图形会话、glibc 与系统依赖（GTK3/WebKitGTK 4.1/ffmpeg）。"
    )
}

function Copy-Artifact([string]$From, [string]$To) {
    if (-not (Test-Path $From)) {
        Write-Host "  跳过（未生成）：$From" -ForegroundColor Yellow
        return
    }
    $parent = Split-Path -Parent $To
    New-Item -ItemType Directory -Path $parent -Force | Out-Null
    Copy-Item $From $To -Force
    Write-Host "  $To" -ForegroundColor Green
}

function Package-Output($plan) {
    if (-not $Package) { return }
    if ($DryRun) {
        Write-Section "DryRun：跳过产物复制"
        return
    }
    if ($plan.Platform -in @("android", "ios")) {
        Write-Hint "移动端产物由 Tauri 生成，脚本不复制原始二进制；请使用 Tauri bundle 输出。"
        return
    }

    $out = if ($OutputDir.Trim().Length -gt 0) {
        if ([System.IO.Path]::IsPathRooted($OutputDir)) { $OutputDir } else { Join-Path $repo $OutputDir }
    } else {
        $suffix = if ($Mode -eq "debug") { "-debug" } else { "" }
        $distName = if ($plan.Static) { "linux-static" } else { $plan.Platform }
        Join-Path $repo "dist/$distName$suffix"
    }
    $cargoDir = Get-CargoArtifactDir
    $exe = if ($plan.Platform -eq "windows") { ".exe" } else { "" }
    Write-Section "复制产物到 $out"

    $rustBinaries = @()
    if ($plan.Static) {
        # 静态服务器版：clientd/client-web + 可选 web-server/signal；其余
        # glibc 桌面二进制不在这个目标里。
        $rustBinaries += @("clientd", "client-web", "web-server", "signal")
    } elseif ($plan.Components -contains "client") {
        $rustBinaries += @("client$exe", "clientd$exe", "ipc-probe$exe", "service-installer$exe", "taromesh-tray$exe", "taromesh-updater$exe")
    }
    if ($plan.Components -contains "web-server") { $rustBinaries += "web-server$exe" }
    
    foreach ($name in $rustBinaries) {
        Copy-Artifact (Join-Path $cargoDir $name) (Join-Path $out $name)
    }

    if ($plan.Components -contains "client-gui") {
        $gui = Join-Path (Get-TauriArtifactDir $plan) "client-gui$exe"
        Copy-Artifact $gui (Join-Path $out "client-gui$exe")
    }

    if ($plan.Platform -eq "windows") {
        $wintun = Join-Path $repo "wintun.dll"
        if (Test-Path $wintun) {
            Copy-Artifact $wintun (Join-Path $out "wintun.dll")
        } else {
            Write-Hint "未找到 wintun.dll；Windows 的 system TUN 后端运行时需要它。"
        }
        # 只保留本项目的正式安装器与绿色 zip。删除以前由 Tauri 默认
        # bundler 留下的重复 setup.exe / msi（仅匹配这些生成物，不碰用户文件）。
        foreach ($pattern in @("TaroMesh_*_x64-setup.exe", "TaroMesh_*_x64_en-US.msi")) {
            Get-ChildItem (Join-Path $out $pattern) -File -ErrorAction SilentlyContinue |
                Remove-Item -Force -ErrorAction SilentlyContinue
        }
        # 正式安装程序：升级检测/自动卸载旧程序/服务注册/自带卸载器。
        Package-WindowsInstaller $plan $out
    }

    if ($plan.Static) {
        Package-LinuxInstaller $plan $out
        Package-LinuxWebServerInstaller $plan $out
    }
    if ($plan.Platform -eq "linux" -and -not $plan.Static) {
        Package-LinuxDesktopInstaller $plan $out
    }

    Write-Hint "输出目录：$out"
}

function Show-Plan($plan) {
    Write-Host ""
    Write-Host "TaroMesh 构建计划" -ForegroundColor Green
    Write-Host "  仓库：$repo"
    Write-Host "  主机：$($plan.Host)"
    Write-Host "  目标平台：$($plan.Platform)"
    if ($plan.Static) {
        Write-Host "  构建形态：静态 musl（无 RDP，clientd + client-web）" -ForegroundColor Yellow
    }
    Write-Host "  组件：$($plan.Components -join ', ')"
    Write-Host "  模式：$Mode"
    if ($TargetTriple) { Write-Host "  target：$TargetTriple" }
    if ($Package) {
        $distName = if ($plan.Static) { "linux-static" } else { $plan.Platform }
        $out = if ($OutputDir.Trim().Length -gt 0) { $OutputDir } else { "dist/$distName$(if ($Mode -eq 'debug') { '-debug' } else { '' })" }
        Write-Host "  打包输出：$out"
    }
    if ($Test) { Write-Host "  测试：cargo test --workspace --no-fail-fast" }
    if ($DryRun) { Write-Host "  模式：DryRun（只打印命令）" -ForegroundColor Yellow }
}

# macOS 在 Windows/Linux 开发机上通过 SSH 远端构建。
#   - 不带 -Package：调 scripts/build.macos.sh，编译 + 测试 + 回传二进制/GUI
#     到 dist/macos/（快速迭代，不出安装包）。
#   - 带 -Package：调 scripts/build.macos-app.sh，在上面基础上再编译 NE、
#     用 Developer ID（或 dev/ad-hoc）签名、组装绿色包并生成 .dmg，
#     一并回传到 dist/macos/（正式交付入口）。
if ($Platform -eq "macos" -and -not $IsMacOS -and -not $TargetTriple) {
    if (-not (Get-Command "bash" -ErrorAction SilentlyContinue)) {
        Fail "需要 bash 来执行 macOS 构建脚本。" @("Windows 请安装 Git for Windows（自带 Git Bash）。")
    }
    if ($CheckOnly) {
        $macArgs = @("scripts/build.macos.sh", "--check-only")
        if ($DryRun) { Write-Section "DryRun：将执行 bash $($macArgs -join ' ')"; exit 0 }
        Write-Section "macOS 工具链检查（scripts/build.macos.sh --check-only）"
        & bash @macArgs
        exit $LASTEXITCODE
    }
    if ($Package) {
        # 完整打包：NE 签名 + 绿色包 + dmg + 回传 dist/macos/。
        $macArgs = @("scripts/build.macos-app.sh")
        if ($Mode -eq "debug") { $macArgs += "--dev" }
        Write-Section "macOS 打包命令：bash $($macArgs -join ' ')"
        if ($env:TAROMESH_TEAM_ID) { Write-Host "  TAROMESH_TEAM_ID=$($env:TAROMESH_TEAM_ID)" }
        if ($env:TAROMESH_SIGN_IDENTITY) { Write-Host "  TAROMESH_SIGN_IDENTITY=$($env:TAROMESH_SIGN_IDENTITY)" }
        if ($env:TAROMESH_APP_PROFILE_FILE) { Write-Host "  TAROMESH_APP_PROFILE_FILE=$($env:TAROMESH_APP_PROFILE_FILE)" }
        if ($env:TAROMESH_NE_PROFILE_FILE) { Write-Host "  TAROMESH_NE_PROFILE_FILE=$($env:TAROMESH_NE_PROFILE_FILE)" }
        if ($DryRun) {
            Write-Section "DryRun：将执行 bash $($macArgs -join ' ')"
            exit 0
        }
        Write-Section "macOS 打包（build.macos-app.sh，产出 .dmg → dist/macos/）"
        & bash @macArgs
        exit $LASTEXITCODE
    }
    $macArgs = @("scripts/build.macos.sh")
    if ($Mode -eq "release") { $macArgs += "--release" }
    $raw = ($Components | ForEach-Object { $_ -split "[,\s;]+" }) |
        Where-Object { $_ -and $_.Trim().Length -gt 0 } |
        ForEach-Object { $_.Trim().ToLowerInvariant() }
    $wantsGui = $raw | Where-Object { $_ -in @("all", "desktop", "gui", "client-gui") }
    if ($SkipWebUi -or -not $wantsGui) { $macArgs += "--skip-gui" }
    if ($DryRun) {
        Write-Section "DryRun：将执行 bash $($macArgs -join ' ')"
        exit 0
    }
    Write-Section "macOS 远端构建（scripts/build.macos.sh）"
    & bash @macArgs
    exit $LASTEXITCODE
}

# iOS 在 Windows/Linux 开发机上通过 SSH 远端构建（见 scripts/build.ios.sh）。
if ($Platform -eq "ios" -and -not $IsMacOS -and -not $TargetTriple) {
    if (-not (Get-Command "bash" -ErrorAction SilentlyContinue)) {
        Fail "需要 bash 来执行 scripts/build.ios.sh。" @("Windows 请安装 Git for Windows（自带 Git Bash）。")
    }
    $iosArgs = @("scripts/build.ios.sh")
    if ($Mode -eq "release") { $iosArgs += "--release" } else { $iosArgs += "--debug" }
    if ($CheckOnly) { $iosArgs += "--check-only" }
    # 真机构建需要 iOS 签名 profile；默认走模拟器（免签名）。
    # TAROMESH_IOS_DEVICE 现在可能是设备 UDID（或旧值 1），非空即按真机构建处理。
    if ($Device -or (-not [string]::IsNullOrWhiteSpace($env:TAROMESH_IOS_DEVICE) -and $env:TAROMESH_IOS_DEVICE -ne "0")) {
        $iosArgs += "--device"
    }
    if ($Install) { $iosArgs += "--install" }
    if ($DryRun) {
        Write-Section "DryRun：将执行 bash $($iosArgs -join ' ')"
        exit 0
    }
    Write-Section "iOS 构建命令：bash $($iosArgs -join ' ')"
    if ($env:TAROMESH_TEAM_ID) { Write-Host "  TAROMESH_TEAM_ID=$($env:TAROMESH_TEAM_ID)" }
    if ($env:TAROMESH_IOS_DEVICE) { Write-Host "  TAROMESH_IOS_DEVICE=$($env:TAROMESH_IOS_DEVICE)" }
    if ($env:TAROMESH_IOS_SIGN_IDENTITY) { Write-Host "  TAROMESH_IOS_SIGN_IDENTITY=$($env:TAROMESH_IOS_SIGN_IDENTITY)" }
    if ($env:TAROMESH_IOS_APP_PROFILE) { Write-Host "  TAROMESH_IOS_APP_PROFILE=$($env:TAROMESH_IOS_APP_PROFILE)" }
    if ($env:TAROMESH_IOS_NE_PROFILE) { Write-Host "  TAROMESH_IOS_NE_PROFILE=$($env:TAROMESH_IOS_NE_PROFILE)" }
    Write-Section "iOS 远端构建（scripts/build.ios.sh）"
    & bash @iosArgs
    exit $LASTEXITCODE
}

# Android 原生壳（Kotlin + Compose + VpnService）在 rustdevhost 上交叉编译并
# 打包 APK：本脚本只做参数转发，一键闭环在 scripts/build.android.ps1 里
# （同步源码 -> cargo ndk -> gradlew -> 回传 artifacts/android/）。
if ($Platform -eq "android") {
    $androidArgs = @(
        "-File", (Join-Path $PSScriptRoot "build.android.ps1"),
        "-Mode", $Mode
    )
    if ($CheckOnly) { $androidArgs += "-CheckOnly" }
    # 构建后直接部署到 Android 设备/模拟器（安装 + 可选启动/验证）。
    if ($Install) { $androidArgs += "-Install" }
    if ($AndroidDevice) { $androidArgs += @("-Device", $AndroidDevice) }
    if ($Launch) { $androidArgs += "-Launch" }
    if ($Verify) { $androidArgs += "-Verify" }
    if ($DryRun) {
        Write-Section "DryRun：将执行 pwsh $($androidArgs -join ' ')"
        exit 0
    }
    Write-Section "Android 远端构建（scripts/build.android.ps1）"
    & pwsh @androidArgs
    exit $LASTEXITCODE
}

$plan = Resolve-PlatformAndComponents
Show-Plan $plan
Test-PlatformDependencies $plan
# 图标一致性：各平台构建都消费仓库里已生成的图标（图标是源码的一部分，不在
# 构建机上重新生成——避免不同 Pillow/tauri 版本导致图标漂移）。这里只确认
# **已入库**的图标文件都在；缺了就失败，而不是打出一个没图标的包。
if (-not $DryRun -and $plan.Platform -in @("windows", "linux", "macos", "android", "ios")) {
    $requiredIcons = switch ($plan.Platform) {
        "windows" { @("client-gui/src-tauri/icons/icon.ico", "client-gui/src-tauri/icons/icon.png") }
        "macos"   { @("client-gui/src-tauri/icons/icon.icns", "client-gui/src-tauri/icons/tray-template.png") }
        "linux"   { @("client-gui/src-tauri/icons/icon.png") }
        "android" { @("android/app/src/main/res/mipmap-xxxhdpi/ic_launcher.png") }
        "ios"     { @("ios/TaroMeshIOS/Assets.xcassets/AppIcon.appiconset/AppIcon-1024.png") }
    }
    foreach ($relative in $requiredIcons) {
        if (-not (Test-Path (Join-Path $repo $relative))) {
            Fail "缺少图标：$relative" @(
                "在开发机执行：pwsh -File scripts/gen-icons.ps1",
                "生成结果要一起提交（各平台构建机不重新生成图标）。"
            )
        }
    }
}

if ($CheckOnly) {
    Write-Host ""
    Write-Host "工具链检查通过。" -ForegroundColor Green
    exit 0
}

if ($plan.Components -contains "web-ui") {
    Ensure-WebUi
}
Build-RustComponents $plan
Build-TauriComponent $plan
Run-Tests $plan
Package-Output $plan

Write-Host ""
Write-Host "构建完成：$($plan.Components -join ', ') ($($plan.Platform), $Mode)" -ForegroundColor Green
if ($Package) {
    Write-Host "产物目录：$(if ($OutputDir.Trim().Length -gt 0) { $OutputDir } else { "dist/$($plan.Platform)$(if ($Mode -eq 'debug') { '-debug' } else { '' })" })" -ForegroundColor Green
}
