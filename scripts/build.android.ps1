#requires -Version 7.0
<#
.SYNOPSIS
  Windows -> SSH Android 构建（在 rustdevhost 上交叉编译 Rust 并打 APK）。

.DESCRIPTION
  一键闭环：同步源码 -> 生成 assets -> cargo ndk 编译 libclient.so ->
  gradle 打包（release 用本地 keystore 签名）-> 校验签名 -> 回传 APK ->
  （可选）安装并启动到 Android 设备/模拟器。

  构建机默认 rustdevhost（SSH 别名，可用 -BuildHost 覆盖），需预先安装：
    - Android SDK（platforms;android-35 / build-tools;35.0.0 / platform-tools）
    - NDK 27.2.12479018
    - JDK 17（~/opt/jdk17）
    - cargo-ndk 与 rustup target aarch64-linux-android / x86_64-linux-android
  安装步骤见 docs/internal/android-migration.md。

  签名：读取 android/keystore.properties（本地私有，已 gitignore），构建时
  临时同步到构建机，构建结束后从构建机删除。release 没有签名材料会直接失败。

.EXAMPLE
  .\scripts\build.android.ps1

.EXAMPLE
  .\scripts\build.android.ps1 -Mode debug -SkipTests

.EXAMPLE
  .\scripts\build.android.ps1 -Install

.EXAMPLE
  .\scripts\build.android.ps1 -Install -Device 198.18.243.139:5555 -Launch -Verify

.EXAMPLE
  .\scripts\build.android.ps1 -CheckOnly
#>
[CmdletBinding()]
param(
    [string]$BuildHost = "rustdevhost",
    [string]$RemoteDir = "taromesh-android",
    [ValidateSet("release", "debug")]
    [string]$Mode = "release",
    # 跳过 Rust workspace 的 check/test（只出 APK 时用）。
    [switch]$SkipTests,
    # 只检查远端工具链，不编译。
    [switch]$CheckOnly,
    # 构建成功后自动安装到设备。
    [switch]$Install,
    # 目标设备序列号（ip:5555 会自动 adb connect）；缺省用唯一在线设备。
    [string]$Device = "198.18.243.139:5555",
    # 安装后启动应用。
    [switch]$Launch,
    # 安装/启动后拉取运行状态与 logcat，确认进程真的起来了。
    [switch]$Verify,
    # 安装前先卸载旧包（签名变更后覆盖安装会失败时用）。
    [switch]$Uninstall,
    # APK 内配置的信令地址（写进 config.ini）。
    [string]$SignalUrl = "wss://signal.example.com:8081/ws",
    # 跳过签名材料同步（只在调试签名相关问题时用）。
    [switch]$NoSign
)

$ErrorActionPreference = "Stop"
$repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

# 版本号单一真源：把根 Cargo.toml 的版本同步到 gradle 等清单，必须在
# 生成远端文件清单之前执行，否则同步到构建机的还是旧版本。
if (Get-Command node -ErrorAction SilentlyContinue) {
    & node (Join-Path $repo 'scripts/sync-version.mjs')
    if ($LASTEXITCODE -ne 0) { throw 'sync-version 失败' }
} else {
    Write-Warning '未找到 node，跳过版本号同步（gradle 版本可能漂移）'
}

$archive = Join-Path $env:TEMP "taromesh-android-src.tgz"
$manifest = Join-Path $env:TEMP "taromesh-android-files.txt"
$remoteArchive = "/tmp/taromesh-android-src.tgz"
$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$remoteArtifact = "/tmp/taromesh-android-artifacts-$stamp"
$localArtifact = Join-Path $repo "artifacts/android/$stamp"
$started = Get-Date

function Invoke-Remote {
    param([string]$Command)
    & ssh -o BatchMode=yes -o ConnectTimeout=10 $BuildHost $Command
    if ($LASTEXITCODE -ne 0) {
        throw "远端命令失败（$BuildHost）：$Command"
    }
}

foreach ($tool in @("ssh", "scp", "tar", "git")) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
        throw "缺少命令：$tool（需要 Git for Windows / Windows OpenSSH）"
    }
}

Write-Host "== [1/6] 检查远端可达性 ..." -ForegroundColor Cyan
Invoke-Remote "echo connected"
Invoke-Remote "test -d ~/android-sdk/ndk/27.2.12479018 && test -d ~/android-sdk/platforms/android-35 && echo toolchain-ok" | Out-Null

if ($CheckOnly) {
    Write-Host "远端可达且 Android SDK/NDK 存在；完整工具链检查请执行同步后的 build.android.sh --check-only。" -ForegroundColor Green
    exit 0
}

# 签名材料（本地私有，不入库）：构建时临时上传，构建结束删除。
$keystoreProps = Join-Path $repo "android/keystore.properties"
$keystoreDir = Join-Path $repo "android/keystore"
if ($Mode -eq "release" -and -not $NoSign) {
    if (-not (Test-Path $keystoreProps)) {
        throw "release 需要签名配置：$keystoreProps（storeFile/storePassword/keyAlias/keyPassword）"
    }
    $storeFileLine = (Get-Content $keystoreProps | Where-Object { $_ -match '^storeFile=' } | Select-Object -First 1)
    $storeFile = ($storeFileLine -replace '^storeFile=', '').Trim()
    $resolvedKeystore = if ([System.IO.Path]::IsPathRooted($storeFile)) { $storeFile } else { Join-Path (Join-Path $repo "android") $storeFile }
    if (-not (Test-Path $resolvedKeystore)) { throw "找不到 keystore：$resolvedKeystore" }
}
Push-Location $repo
try {
    Write-Host "== [2/6] 打包工作区（tracked + 未忽略的新文件）..." -ForegroundColor Cyan
    $files = @(git ls-files -co --exclude-standard | Where-Object {
        Test-Path (Join-Path $repo $_)
    })
    # web/dist 被 .gitignore 排除，但 web-server 用 rust-embed 把它编进二进制：
    # 远端的 `cargo check --workspace --all-targets` / `cargo test` 会因缺少
    # `WebAssets::get` 直接编译失败（RustEmbed 的 folder 不存在）。这里按
    # build-linux.ps1 的做法显式带上。
    $webDist = Join-Path $repo "web\dist"
    if (Test-Path $webDist) {
        $extra = Get-ChildItem $webDist -Recurse -File | ForEach-Object {
            $_.FullName.Substring($repo.Length).TrimStart('\').Replace('\', '/')
        }
        $files = @(@($files) + @($extra) | Sort-Object -Unique)
    } else {
        throw "缺少 web/dist（web-server 需要嵌入前端静态文件），请先构建 web 前端"
    }
    if ($files.Count -eq 0) { throw "git ls-files 没有返回文件" }
    [System.IO.File]::WriteAllText(
        $manifest,
        ($files -join "`n") + "`n",
        [System.Text.UTF8Encoding]::new($false)
    )
    if (Test-Path $archive) { Remove-Item $archive -Force }
    $tarArgs = @('-czf', $archive, '-T', $manifest)
    if (((& tar --version 2>&1 | Out-String) -match 'GNU tar')) {
        $tarArgs = @('--force-local') + $tarArgs
    }
    & tar @tarArgs
    if ($LASTEXITCODE -ne 0) { throw "tar 打包失败" }
    Write-Host ("    {0:N0} 个文件，{1:N1} MB" -f $files.Count, ((Get-Item $archive).Length / 1MB))

    Write-Host "== [3/6] 同步到 $BuildHost ..." -ForegroundColor Cyan
    Invoke-Remote "mkdir -p `"$RemoteDir`""
    # 保留 target（增量编译）与 .git，其余清空避免脏状态。
    Invoke-Remote "cd `"$RemoteDir`" && find . -mindepth 1 -maxdepth 1 ! -name target ! -name .git -exec rm -rf {} + || true"
    & scp -o BatchMode=yes $archive "${BuildHost}:$remoteArchive"
    if ($LASTEXITCODE -ne 0) { throw "scp 上传失败" }
    Invoke-Remote "cd `"$RemoteDir`" && tar -xzf `"$remoteArchive`" && rm -f `"$remoteArchive`""

    # 开发 CA 不在 git 里，但打包 config.ini 的 assets 需要它。
    $certsDir = Join-Path $repo "certs"
    if (Test-Path $certsDir) {
        & scp -r -o BatchMode=yes $certsDir "${BuildHost}:$RemoteDir/" 2>$null
        if ($LASTEXITCODE -ne 0) { throw "复制 certs 到构建机失败" }
    }

    # 签名材料：keystore.properties + keystore/（都在 gitignore 内，不会随源码包同步）。
    if ($Mode -eq "release" -and -not $NoSign) {
        & scp -o BatchMode=yes $keystoreProps "${BuildHost}:$RemoteDir/android/keystore.properties"
        if ($LASTEXITCODE -ne 0) { throw "上传 keystore.properties 失败" }
        Invoke-Remote "mkdir -p `"$RemoteDir/android/keystore`""
        & scp -r -o BatchMode=yes "$keystoreDir/*.jks" "${BuildHost}:$RemoteDir/android/keystore/"
        if ($LASTEXITCODE -ne 0) { throw "上传 keystore 失败" }
        # 构建机上收紧权限，构建结束会删除。
        Invoke-Remote "chmod 600 `"$RemoteDir/android/keystore.properties`" `"$RemoteDir/android/keystore`"/*.jks"
    }

    Write-Host "== [4/6] 远端编译 + 打包 + 签名 ..." -ForegroundColor Cyan
    $modeArg = if ($Mode -eq "release") { "--release" } else { "--debug" }
    $shArgs = @($modeArg)
    if ($SkipTests) { $shArgs += "--skip-tests" }
    if ($Uninstall) { $shArgs += "--uninstall" }
    $remoteCommand = "cd `"$RemoteDir`" && TAROMESH_SIGNAL_URL=`"$SignalUrl`" TAROMESH_ARTIFACT_DIR=`"$remoteArtifact`" bash scripts/build.android.sh $($shArgs -join ' ')"
    & ssh -o BatchMode=yes -o ConnectTimeout=10 $BuildHost $remoteCommand
    if ($LASTEXITCODE -ne 0) { throw "远端构建失败" }

    Write-Host "== [5/6] 回传产物 ..." -ForegroundColor Cyan
    New-Item -ItemType Directory -Force -Path $localArtifact | Out-Null
    & scp -r -o BatchMode=yes "${BuildHost}:$remoteArtifact/." $localArtifact
    if ($LASTEXITCODE -ne 0) { throw "回传产物失败" }
    # 远端产物目录保留到安装步骤之后（安装直接用构建机上的 APK，少传一次），
    # 最终在 finally 里统一清理。
    Get-ChildItem $localArtifact | ForEach-Object { Write-Host "    $($_.Name)" }

    # 同步到开发机 dist/android/：只保留最新一次构建的 APK，便于直接取用。
    $distDir = Join-Path $repo "dist\android"
    New-Item -ItemType Directory -Force -Path $distDir | Out-Null
    Get-ChildItem $distDir -Filter *.apk -ErrorAction SilentlyContinue | Remove-Item -Force
    $apks = @(Get-ChildItem $localArtifact -Filter *.apk)
    if ($apks.Count -eq 0) { throw "没有找到 APK 产物（$localArtifact）" }
    $deployedApk = $null
    foreach ($apk in $apks) {
        $dest = Join-Path $distDir ("taromesh-android-{0}-{1}.apk" -f $Mode, $stamp)
        Copy-Item $apk.FullName $dest -Force
        Write-Host "    $dest" -ForegroundColor Green
        $deployedApk = $dest
    }

    if ($Install) {
        Write-Host "== [6/6] 安装到设备 $Device ..." -ForegroundColor Cyan
        # adb 在构建机上（与模拟器同网段），本机不需要 Android SDK。
        $adb = '~/android-sdk/platform-tools/adb'
        # 安装用本地回传的 APK 上传一次：不依赖远端产物目录的存活时序
        # （该目录在回传后由 finally 统一清理），也便于失败后人工复现。
        $localApk = (Get-ChildItem $localArtifact -Filter *.apk | Select-Object -First 1).FullName
        $remoteApkPath = "/tmp/taromesh-deploy-$stamp.apk"
        & scp -o BatchMode=yes $localApk "${BuildHost}:$remoteApkPath"
        if ($LASTEXITCODE -ne 0) { throw "上传 APK 到构建机失败" }
        Invoke-Remote "$adb connect $Device >/dev/null 2>&1 || true"
        Invoke-Remote "$adb -s $Device wait-for-device"
        Invoke-Remote "$adb -s $Device shell getprop ro.product.cpu.abi"
        if ($Uninstall) {
            Invoke-Remote "$adb -s $Device uninstall com.taromesh.client >/dev/null 2>&1 || true"
        }
        # 无线 adb 偶发瞬时断连（install 静默返回非零），重连后重试；
        # 该模拟器上流式安装也偶发失败，固定 --no-streaming。
        $installed = $false
        for ($attempt = 1; $attempt -le 3; $attempt++) {
            & ssh -o BatchMode=yes -o ConnectTimeout=10 $BuildHost "$adb connect $Device >/dev/null 2>&1 || true; $adb -s $Device install -r --no-streaming `"$remoteApkPath`""
            if ($LASTEXITCODE -eq 0) { $installed = $true; break }
            Write-Host "    第 $attempt 次安装失败，3 秒后重试 ..." -ForegroundColor Yellow
            Start-Sleep -Seconds 3
        }
        if (-not $installed) {
            throw "adb install 失败（签名冲突时加 -Uninstall 先卸载旧包）"
        }
        Invoke-Remote "$adb -s $Device shell dumpsys package com.taromesh.client | grep -E 'versionName|versionCode' | head -2"

        if ($Launch -or $Verify) {
            Invoke-Remote "$adb -s $Device shell monkey -p com.taromesh.client -c android.intent.category.LAUNCHER 1 >/dev/null 2>&1 || true"
            Start-Sleep -Seconds 5
        }
        if ($Verify) {
            Write-Host "    -- 进程 / 版本 --" -ForegroundColor DarkGray
            & ssh -o BatchMode=yes $BuildHost "$adb -s $Device shell 'ps -A | grep taromesh'; true"
            & ssh -o BatchMode=yes $BuildHost "$adb -s $Device shell pidof com.taromesh.client || echo APP_NOT_RUNNING"
            # 首次启动后 App 会申请 VPN 授权，日志里能看到守护进程启动过程。
            $logDir = Join-Path $localArtifact "device-$stamp"
            New-Item -ItemType Directory -Force -Path $logDir | Out-Null
            $remoteLog = "/tmp/taromesh-logcat-$stamp.txt"
            if ($LASTEXITCODE -eq 0) {
                & ssh -o BatchMode=yes $BuildHost "$adb -s $Device logcat -d -v time > $remoteLog 2>&1 || true"
                & scp -o BatchMode=yes "${BuildHost}:$remoteLog" $logDir 2>$null
                & ssh -o BatchMode=yes $BuildHost "rm -f $remoteLog"
            }
            $logFile = Join-Path $logDir "logcat.txt"
            if (Test-Path $logFile) {
                $crashes = @(Select-String -Path $logFile -Pattern 'FATAL EXCEPTION')
                if ($crashes.Count -gt 0) {
                    Write-Host "    !! logcat 中发现 $($crashes.Count) 条崩溃记录：" -ForegroundColor Yellow
                    $crashes | Select-Object -First 5 | ForEach-Object { Write-Host "       $($_.Line)" }
                } else {
                    Write-Host "    logcat 无 FATAL EXCEPTION。" -ForegroundColor Green
                }
                Write-Host "    日志：$logFile"
            }
        }
    }
}
finally {
    # 私钥材料不留在构建机上；临时产物与打包文件也一并清理。
    try {
        & ssh -o BatchMode=yes -o ConnectTimeout=10 $BuildHost "rm -f `"$RemoteDir/android/keystore.properties`" `"$RemoteDir/android/keystore`"/*.jks; rm -rf `"$remoteArtifact`"" 2>$null
    } catch {
        Write-Warning "清理构建机临时文件失败（请手动检查 $RemoteDir/android/keystore）"
    }
    Pop-Location
    Remove-Item -LiteralPath $archive -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $manifest -Force -ErrorAction SilentlyContinue
}

$elapsed = (Get-Date) - $started
Write-Host ""
Write-Host ("Android 构建完成（{0}，{1}），耗时 {2:N1} 分钟。" -f $Mode, $BuildHost, $elapsed.TotalMinutes) -ForegroundColor Green
Write-Host "产物：$localArtifact" -ForegroundColor Green
if ($Install) { Write-Host "已安装到：$Device" -ForegroundColor Green }
