#Requires -RunAsAdministrator
<#
 migrate-nodedock-to-taromesh.ps1

 一次性迁移脚本（Windows）：删除上一代 "nodedock" 命名的服务与残留进程，备份旧数据目录。
 幂等，可重复执行。旧数据默认只备份；加 -Purge 才删除。
 外部域名（*.nodedock.dev / *.nodedock.net）本脚本不涉及：taromesh.dev/net
 尚未注册，线上端点保持原域名。

 用法:
   powershell -ExecutionPolicy Bypass -File scripts\migrate-nodedock-to-taromesh.ps1
   powershell -ExecutionPolicy Bypass -File scripts\migrate-nodedock-to-taromesh.ps1 -Purge
#>
param([switch]$Purge)

$ErrorActionPreference = 'Stop'
function Log($m) { Write-Host "[migrate] $m" }

$ts = Get-Date -Format 'yyyyMMdd-HHmmss'
$bk = Join-Path $env:LOCALAPPDATA "taromesh-migration-backup-$ts"
New-Item -ItemType Directory -Force -Path $bk | Out-Null

# ---- 1. 旧 Windows 服务 nodedock-daemon* ----
$svcs = Get-Service -Name 'nodedock-daemon*' -ErrorAction SilentlyContinue
foreach ($s in $svcs) {
    Log "停止并删除服务 $($s.Name)"
    & sc.exe stop $s.Name | Out-Null
    Start-Sleep -Milliseconds 500
    & sc.exe delete $s.Name | Out-Null
}

# ---- 2. 旧托盘 / 更新器进程 ----
Get-Process -Name 'nodedock-tray','nodedock-updater' -ErrorAction SilentlyContinue |
    Stop-Process -Force -ErrorAction SilentlyContinue

# ---- 3. 旧数据目录（默认备份） ----
$dataDirs = @(
    (Join-Path $env:ProgramData 'nodedock'),
    (Join-Path $env:LOCALAPPDATA 'nodedock'),
    (Join-Path $env:APPDATA 'nodedock')
)
foreach ($d in $dataDirs) {
    if (Test-Path $d) {
        Log "备份 $d"
        Copy-Item -Recurse -Force $d (Join-Path $bk (Split-Path $d -Leaf))
    }
}

if ($Purge) {
    foreach ($d in $dataDirs) {
        if (Test-Path $d) { Log "删除 $d"; Remove-Item -Recurse -Force $d }
    }
}

Log "完成。旧数据已备份到: $bk"
Log "启动 TaroMesh 并验证无误后，可手动删除该备份，或用 -Purge 重跑。"
