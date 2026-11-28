# 本地复刻 CI：fmt + check + test + 前端 tsc。
#
#   pwsh -File scripts/ci.ps1
#   pwsh -File scripts/ci.ps1 -SkipTests          # 只跑编译/格式
#   pwsh -File scripts/ci.ps1 -SkipFrontend       # 只跑 Rust
param(
    [switch]$SkipTests,
    [switch]$SkipFrontend
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root

# 版本号单一真源：CI 里拦截漂移（缺 node 视为失败——CI 必须带 node）。
& node (Join-Path $root 'scripts/sync-version.mjs') --check
if ($LASTEXITCODE -ne 0) { throw '版本号漂移：请运行 node scripts/sync-version.mjs 后提交' }

$env:TMP = Join-Path $root '.tmp'
$env:TEMP = $env:TMP
New-Item -ItemType Directory -Force $env:TMP | Out-Null
if (-not $env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR = Join-Path $root '.dsh-target'
}

function Invoke-Step([string]$Name, [scriptblock]$Command) {
    Write-Host "== $Name" -ForegroundColor Cyan
    & $Command
    if ($LASTEXITCODE -ne 0) {
        throw "$Name 失败（exit $LASTEXITCODE）"
    }
}

Invoke-Step 'cargo fmt --all --check' { cargo fmt --all --check }
Invoke-Step 'cargo check --workspace --all-targets' { cargo check --workspace --all-targets }
# `server` feature（clientd / 内嵌 TURN）默认不编进来，必须单独 check/test，
# 否则 relay-only 的 TURN 数据面回归（embedded_turn_relay_only_*，覆盖 ChannelData
# padding 破坏 DTLS 的坑）在默认 CI 里根本不会跑到，服务器端回归能溜过去。
Invoke-Step 'cargo check -p client --features server --all-targets' { cargo check -p client --features server --all-targets }
if (-not $SkipTests) {
    Invoke-Step 'cargo test --workspace' { cargo test --workspace }
    Invoke-Step 'cargo test -p client --features server' { cargo test -p client --features server }
}
if (-not $SkipFrontend) {
    Invoke-Step 'tsc client-gui' { pnpm --dir client-gui exec tsc --noEmit }
    Invoke-Step 'tsc web/app' { pnpm --dir web/app exec tsc --noEmit }
}
Write-Host 'CI passed.' -ForegroundColor Green
