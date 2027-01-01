<#
.SYNOPSIS
  TaroMesh OpenWrt 一键构建（Windows 开发机 → devserver → 产物回传）。

.DESCRIPTION
  -Target aarch64：厂商 immortalwrt 树（hc_cpe），产出 .ipk + 固件。
  -Target mips   ：OpenWrt 23.05 SDK（ramips/mt7620，如 zbt-we826-16m），
                   由 openwrt/mips/prepare-src.sh 组装源码（含 ring→scytale-ring
                   等 MIPS 补丁），只产 .ipk。

  流程：打包仓库 → 同步到 devserver ~/openwrt/taromesh-repo → 调远端
  scripts/build.openwrt.sh → 回传 artifacts/openwrt/<target>/<stamp>/。

  注意：Git 自带的 GNU tar 会把 `C:\...` 当作 `host:path`，所以本脚本统一用
  相对路径传文件，避免 Windows 盘符冒号。

.PARAMETER Target
  aarch64（默认）或 mips。

.PARAMETER Mode
  package / firmware / all（aarch64 有效；mips 只产 ipk）。

.PARAMETER RemoteHost
  远端 SSH 目标，默认 build-host。

.PARAMETER Tree
  aarch64：厂商 immortalwrt 树根目录。

.PARAMETER Sdk
  mips：OpenWrt SDK 根目录。
#>
[CmdletBinding()]
param(
    [ValidateSet("aarch64", "mips")]
    [string]$Target = "aarch64",
    [ValidateSet("package", "firmware", "all")]
    [string]$Mode = "all",
    [string]$RemoteHost = "build-host",
    [string]$Tree = "/home/taromesh/openwrt/immortalwrt/immortalwrt-mt798x-cpe",
    [string]$Sdk = "/home/taromesh/openwrt/sdk-ramips"
)

$ErrorActionPreference = "Stop"

$repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

# 版本号单一真源：同步 OpenWrt Makefile 的 PKG_VERSION，必须在打包同步前完成。
if (Get-Command node -ErrorAction SilentlyContinue) {
    & node (Join-Path $repo 'scripts/sync-version.mjs')
    if ($LASTEXITCODE -ne 0) { throw 'sync-version 失败' }
} else {
    Write-Warning '未找到 node，跳过版本号同步（OpenWrt PKG_VERSION 可能漂移）'
}

$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$remoteHome = "/home/taromesh/openwrt"
$remoteTmp = "$remoteHome/taromesh-sync-$stamp.tar.gz"
$remoteRepo = "$remoteHome/taromesh-repo"
$artifactDir = Join-Path $repo "artifacts/openwrt/$Target/$stamp"
New-Item -ItemType Directory -Force -Path $artifactDir | Out-Null

Write-Host "== 0/5 检查前端产物（client-gui/ui-dist）==" -ForegroundColor Cyan
$uiDist = Join-Path $repo "client-gui/ui-dist/index.html"
$srcRoot = Join-Path $repo "client-gui/src"
$needFrontend = -not (Test-Path $uiDist)
if (-not $needFrontend) {
    $uiTime = (Get-Item $uiDist).LastWriteTimeUtc
    $newer = Get-ChildItem $srcRoot -Recurse -File |
        Where-Object { $_.LastWriteTimeUtc -gt $uiTime } | Select-Object -First 1
    if ($newer) {
        $needFrontend = $true
        Write-Host "前端源码有更新（$($newer.Name)），重新构建 ui-dist" -ForegroundColor Yellow
    }
}
if ($needFrontend) {
    Push-Location (Join-Path $repo "client-gui")
    try {
        & npm run build
        if ($LASTEXITCODE -ne 0) { throw "前端构建失败（client-gui 里执行 npm run build）" }
    } finally { Pop-Location }
}
else {
    Write-Host "ui-dist 已是最新" -ForegroundColor DarkGray
}

Write-Host "== 1/5 打包源码（target=$Target）==" -ForegroundColor Cyan
$tarName = ".taromesh-src-$stamp.tar.gz"   # 相对路径：避免 GNU tar 把 C: 当远端主机
Push-Location $repo
try {
    & tar --exclude='./client-gui/node_modules' `
          --exclude='./client-gui/src-tauri' `
          --exclude='./client-gui/dist' `
          --exclude='./vendor/*/target' `
          -czf $tarName Cargo.toml Cargo.lock crates vendor certs client-gui/ui-dist openwrt scripts
    if ($LASTEXITCODE -ne 0) { throw "tar 打包失败" }

    Write-Host "== 2/5 上传仓库镜像 ==" -ForegroundColor Cyan
    & scp $tarName "${RemoteHost}:$remoteTmp"; if ($LASTEXITCODE -ne 0) { throw "scp 源码失败" }
} finally {
    Remove-Item -Force $tarName -ErrorAction SilentlyContinue
    Pop-Location
}

& ssh $RemoteHost "rm -rf $remoteRepo && mkdir -p $remoteRepo && tar xzf $remoteTmp -C $remoteRepo && rm -f $remoteTmp"
if ($LASTEXITCODE -ne 0) { throw "远端解压失败" }

if ($Target -eq "aarch64") {
    Write-Host "== 3/5 同步源码到厂商树 package/taromesh/src ==" -ForegroundColor Cyan
    # 兼容改名前的厂商树：旧版本本地包目录叫 package/reburn，.config 里也是
    # CONFIG_PACKAGE_reburn=y。这里做一次幂等迁移（目录改名 + 配置开关改名，
    # 并清掉旧名字的 ipk），否则后续 package/taromesh/compile 会因目录不存在失败。
    $migrate = 'set -e; T=__TREE__; if [ ! -d "$T/package/taromesh" ] && [ -d "$T/package/reburn" ]; then echo "[migrate] package/reburn -> package/taromesh"; mv "$T/package/reburn" "$T/package/taromesh"; fi; if [ -f "$T/.config" ]; then sed -i "s/CONFIG_PACKAGE_reburn/CONFIG_PACKAGE_taromesh/g" "$T/.config"; fi; find "$T/bin/packages" -name "reburn_*.ipk" -delete 2>/dev/null || true'
    $migrate = $migrate.Replace('__TREE__', $Tree)
    & ssh $RemoteHost $migrate
    if ($LASTEXITCODE -ne 0) { throw "厂商树改名迁移失败" }
    & ssh $RemoteHost "cd $Tree/package/taromesh && rm -rf src && mkdir -p src && (cd $remoteRepo && tar -cf - Cargo.toml Cargo.lock crates vendor certs client-gui/ui-dist) | tar -xf - -C src && cp $remoteRepo/openwrt/package/taromesh/Makefile $Tree/package/taromesh/Makefile && rm -rf $Tree/package/taromesh/files && cp -r $remoteRepo/openwrt/package/taromesh/files $Tree/package/taromesh/files"
    if ($LASTEXITCODE -ne 0) { throw "同步到厂商树失败" }
} else {
    Write-Host "== 3/5 mips：源码由远端 prepare-src.sh 组装 ==" -ForegroundColor Cyan
}

Write-Host "== 4/5 远端构建（$Target / $Mode）==" -ForegroundColor Cyan
& ssh $RemoteHost "TAROMESH_OPENWRT_TARGET=$Target TAROMESH_REPO_DIR=$remoteRepo OPENWRT_TREE=$Tree OPENWRT_SDK=$Sdk bash $remoteRepo/scripts/build.openwrt.sh $Mode"
if ($LASTEXITCODE -ne 0) { throw "远端构建失败" }

Write-Host "== 5/5 回传产物 ==" -ForegroundColor Cyan
# 远端脚本把每个安装形态（compressed / plain）的 ipk 汇总到这里。
$remoteIpkOut = "$remoteHome/taromesh-ipk-out/$Target"
Push-Location $artifactDir
try {
    & scp "${RemoteHost}:$remoteIpkOut/*.ipk" .
    if ($LASTEXITCODE -ne 0) { throw "回传 ipk 失败（$remoteIpkOut）" }
    if ($Target -ne "mips" -and $Mode -ne "package") {
        # 固件镜像仍在树的 bin/targets 下。
        & scp -r "${RemoteHost}:$Tree/bin/targets/mediatek/mt7981" .
        if ($LASTEXITCODE -ne 0) { throw "回传固件失败" }
    }
} finally { Pop-Location }

Write-Host "完成：$artifactDir" -ForegroundColor Green
Get-ChildItem -Recurse $artifactDir -Include *.ipk,*.bin,*.itb,*.tar | Select-Object FullName, Length

# 同步「编译成功的」ipk 到开发机 dist/openwrt-arm64 或 dist/openwrt-mips。
$distName = if ($Target -eq "mips") { "openwrt-mips" } else { "openwrt-arm64" }
$distDir = Join-Path $repo "dist/$distName"
New-Item -ItemType Directory -Force -Path $distDir | Out-Null
Get-ChildItem $distDir -Filter *.ipk -ErrorAction SilentlyContinue | Remove-Item -Force
$ipks = @(Get-ChildItem $artifactDir -Filter *.ipk | Where-Object { $_.Length -gt 0 })
if ($ipks.Count -eq 0) { throw "没有找到 .ipk 安装包（$artifactDir）" }
foreach ($ipk in $ipks) {
    Copy-Item $ipk.FullName (Join-Path $distDir $ipk.Name) -Force
    Write-Host "    $(Join-Path $distDir $ipk.Name)" -ForegroundColor Green
}
