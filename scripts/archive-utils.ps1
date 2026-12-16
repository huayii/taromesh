#requires -Version 7.0
# Shared archive helper for installer packaging (dot-source).
$script:TaroMeshZipHelper = Join-Path $PSScriptRoot "ci/package-zip.py"

function New-ZipFromDirectory {
    param(
        [Parameter(Mandatory = $true)][string]$SourceDir,
        [Parameter(Mandatory = $true)][string]$ZipPath,
        [string]$RootFolderName = "",
        # 为 Linux 制品写入 Unix 权限位（bin/* 与 *.sh 可执行）。
        [switch]$UnixModes
    )
    # Windows 的 .NET ZipArchive 写出的 create_system 是 DOS，Linux unzip 会忽略
    # 高 16 位的 st_mode；改用 Python zipfile 明确写 Unix create_system=3。
    $python = foreach ($name in @("python", "python3", "py")) {
        $cmd = Get-Command $name -ErrorAction SilentlyContinue
        if ($cmd) { $cmd.Source; break }
    }
    if (-not $python) { throw "打包 zip 需要 Python 3（python3/python）" }
    $arguments = @($script:TaroMeshZipHelper, "--source", $SourceDir, "--zip", $ZipPath)
    if ($RootFolderName) { $arguments += @("--root", $RootFolderName) }
    if ($UnixModes) { $arguments += "--unix-modes" }
    & $python @arguments
    if ($LASTEXITCODE -ne 0) { throw "zip 打包失败（exit $LASTEXITCODE）：$ZipPath" }
}
