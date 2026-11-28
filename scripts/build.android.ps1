#requires -Version 7.0
<#
.SYNOPSIS
  Windows -> SSH Android 构建（在 rustdevhost 上交叉编译 Rust 并打 APK）。

.DESCRIPTION
  一键闭环：同步源码 -> 生成 assets -> cargo ndk 编译 libclient.so ->
  gradlew 打包 -> 回传 APK 到 artifacts/android/<stamp>/。

  构建机默认 build-host（SSH 别名，按需覆盖），需预先安装：
    - Android SDK（platforms;android-35 / build-tools;35.0.0 / platform-tools）
    - NDK 27.2.12479018
    - JDK 17（~/opt/jdk17）
    - cargo-ndk 与 rustup target aarch64-linux-android / x86_64-linux-android
  安装步骤见 docs/android-migration.md。

.EXAMPLE
  .\scripts\build.android.ps1

.EXAMPLE
  .\scripts\build.android.ps1 -Mode debug -SkipTests

.EXAMPLE
  .\scripts\build.android.ps1 -CheckOnly
#>
[CmdletBinding()]
param(
    [string]$BuildHost = "build-host",
    [string]$RemoteDir = "taromesh-android",
    [ValidateSet("release", "debug")]
    [string]$Mode = "release",
    # 跳过 Rust workspace 的 check/test（只出 APK 时用）。
    [switch]$SkipTests,
    # 只检查远端工具链，不编译。
    [switch]$CheckOnly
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

Write-Host "== [1/5] 检查远端可达性 ..." -ForegroundColor Cyan
Invoke-Remote "echo connected"
# 工具链自检在同步后由 build.android.sh 执行（首次运行时远端还没有源码）。

if ($CheckOnly) {
    Write-Host "远端可达；完整工具链检查请执行同步后的 build.android.sh --check-only。" -ForegroundColor Green
    exit 0
}

Push-Location $repo
try {
    Write-Host "== [2/5] 打包工作区（tracked + 未忽略的新文件）..." -ForegroundColor Cyan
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

    Write-Host "== [3/5] 同步到 $BuildHost ..." -ForegroundColor Cyan
    Invoke-Remote "mkdir -p `"$RemoteDir`""
    # 保留 target（增量编译）与 jniLibs/本地生成文件，其余清空避免脏状态。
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

    Write-Host "== [4/5] 远端编译 + 打包 ..." -ForegroundColor Cyan
    $modeArg = if ($Mode -eq "release") { "--release" } else { "--debug" }
    $testArg = if ($SkipTests) { "--skip-tests" } else { "" }
    $remoteCommand = "cd `"$RemoteDir`" && TAROMESH_ARTIFACT_DIR=`"$remoteArtifact`" bash scripts/build.android.sh $modeArg $testArg"
    & ssh -o BatchMode=yes -o ConnectTimeout=10 $BuildHost $remoteCommand
    if ($LASTEXITCODE -ne 0) { throw "远端构建失败" }

    Write-Host "== [5/5] 回传产物 ..." -ForegroundColor Cyan
    New-Item -ItemType Directory -Force -Path $localArtifact | Out-Null
    & scp -r -o BatchMode=yes "${BuildHost}:$remoteArtifact/." $localArtifact
    if ($LASTEXITCODE -ne 0) { throw "回传产物失败" }
    Invoke-Remote "rm -rf `"$remoteArtifact`""
    Get-ChildItem $localArtifact | ForEach-Object { Write-Host "    $($_.Name)" }

    # 同步到开发机 dist/android/：只保留最新一次构建的 APK，便于直接取用。
    $distDir = Join-Path $repo "dist\android"
    New-Item -ItemType Directory -Force -Path $distDir | Out-Null
    Get-ChildItem $distDir -Filter *.apk -ErrorAction SilentlyContinue | Remove-Item -Force
    $apks = @(Get-ChildItem $localArtifact -Filter *.apk)
    if ($apks.Count -eq 0) { throw "没有找到 APK 产物（$localArtifact）" }
    foreach ($apk in $apks) {
        $dest = Join-Path $distDir ("taromesh-android-{0}-{1}.apk" -f $Mode, $stamp)
        Copy-Item $apk.FullName $dest -Force
        Write-Host "    $dest" -ForegroundColor Green
    }
}
finally {
    Pop-Location
    Remove-Item -LiteralPath $archive -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $manifest -Force -ErrorAction SilentlyContinue
}

$elapsed = (Get-Date) - $started
Write-Host ""
Write-Host ("Android 构建完成（{0}），耗时 {1:N1} 分钟。产物：{2}" -f $Mode, $elapsed.TotalMinutes, $localArtifact) -ForegroundColor Green
