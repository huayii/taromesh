#requires -Version 7.0
<#
.SYNOPSIS
  生成可分发的 TaroMesh 开源发布树。

.DESCRIPTION
  从当前工作区复制一份“只包含公开内容”的目录，并做最小化后处理：

  - 排除 Signal 服务端（crates/signal）、内部文档（docs/internal）、
    内部 E2E / 调试脚本、构建产物、证书、密钥、本地环境文件；
  - 从 Cargo.toml / CI / 构建脚本中移除 Signal 组件；
  - 扫描高置信度敏感字符串，命中即失败。

  发布时请把 -Dest 目录（默认 dist/open-source）推送到公开仓库，
  **不要**直接推送当前工作区。

.EXAMPLE
  pwsh -File scripts/export-open-source.ps1

.EXAMPLE
  pwsh -File scripts/export-open-source.ps1 -Dest dist/open-source -Force
#>
[CmdletBinding()]
param(
    [string]$Dest = "dist/open-source",
    [switch]$Force
)

$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$destPath = if ([System.IO.Path]::IsPathRooted($Dest)) { $Dest } else { Join-Path $root $Dest }
$destPath = [System.IO.Path]::GetFullPath($destPath)

if ($destPath -notlike (Join-Path $root "dist*")) {
    throw "输出目录必须位于 $root/dist 下，当前为 $destPath"
}
if (Test-Path $destPath) {
    if (-not $Force) { throw "输出目录已存在：$destPath（加 -Force 覆盖）" }
    Remove-Item -LiteralPath $destPath -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $destPath | Out-Null

# 公开树排除规则（路径使用 / 分隔）。
$excludePrefixes = @(
    "crates/signal/",
    "docs/internal/",
    ".opencode/",
    "scripts/e2e/",
    "scripts/dev/",    
    "artifacts/",
    "dist/",
    "migration/",
    "target/",
    "node_modules/",
    "certs/",
    "private/",
    # 固件（ROM）适配层不开源：构建工具、验证脚本、各机型 overlay 与兼容层
    # 只服务自研固件产线，不含可复用能力，且写死了构建机路径/账号。
    # 应用本体的 OpenWrt 安装包（openwrt/package/taromesh/）仍照常发布。
    "openwrt-rom/",
    "openwrt/rom-compat/"
)
$excludeFiles = @(
    "AGENTS.md",
    "readme.txt",
    "scripts/package-servers.ps1",
    "scripts/linux-e2e-secure.sh",
    "scripts/macos-e2e.sh",
    "scripts/deploy.openwrt.sh",
    "scripts/build.openwrt-rom.ps1",
    "scripts/relay-peer-ctl.sh",
    "scripts/build-all.ps1",
    "scripts/migrate-reburn-to-nodedock.ps1",
    "scripts/migrate-reburn-to-nodedock.sh"
)
$excludeGlobs = @(
    "scripts/relay-*",
    "scripts/rdp-*-test.*",
    "scripts/app-filing*",
    "scripts/release-*",
    "scripts/gen-*",
    # 本地临时脚本可能含签名/设备信息，不得进入公开树。
    ".tmp-*"
)

function Test-Excluded([string]$rel) {
    # Public community Signal CA: required by auto-built clients to verify the
    # community Signal server. The private key is still ignored.
    if ($rel -eq "certs/dev-ca.crt") { return $false }
    foreach ($p in $excludePrefixes) {
        if ($rel.StartsWith($p)) { return $true }
    }
    if ($excludeFiles -contains $rel) { return $true }
    foreach ($g in $excludeGlobs) {
        if ($rel -like $g) { return $true }
    }
    return $false
}

$gitFiles = & git -C $root ls-files --cached --others --exclude-standard
if ($LASTEXITCODE -ne 0) { throw "git ls-files 失败" }

# 被 .gitignore 忽略、但**必须**发布出去的文件。
# 这些文件在开发仓库里忽略是对的（本地构建产物/机器相关配置），
# 但它们是 App Store / 运行期必需的交付物，漏掉会让发布物缺件——
# 尤其 iOS 隐私清单，缺了会导致上架被拒。
# 之前靠人工 add -f 补，导出脚本一跑就把它们从发布树里抹掉。
$forceInclude = @(
    "ios/TaroMeshNEIOS/PrivacyInfo.xcprivacy"
)
foreach ($rel in $forceInclude) {
    $src = Join-Path $root $rel
    if (Test-Path -LiteralPath $src -PathType Leaf) {
        $gitFiles += $rel
    } else {
        Write-Warning "强制包含的文件不存在：$rel"
    }
}

$copied = 0
foreach ($f in $gitFiles) {
    $rel = ($f -replace '\\', '/').Trim()
    if (-not $rel -or (Test-Excluded $rel)) { continue }
    $src = Join-Path $root $rel
    if (-not (Test-Path -LiteralPath $src -PathType Leaf)) { continue }
    $dst = Join-Path $destPath $rel
    $dir = Split-Path -Parent $dst
    if ($dir) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    Copy-Item -LiteralPath $src -Destination $dst -Force
    $copied++
}

function Patch-Text([string]$rel, [string]$old, [string]$new, [switch]$Optional) {
    $path = Join-Path $destPath $rel
    if (-not (Test-Path -LiteralPath $path)) { return }
    $text = [System.IO.File]::ReadAllText($path)
    if (-not $text.Contains($old)) {
        if (-not $Optional) { Write-Warning "未找到待替换片段：$rel :: $old" }
        return
    }
    $text = $text.Replace($old, $new)
    [System.IO.File]::WriteAllText($path, $text, [System.Text.UTF8Encoding]::new($false))
}

# Cargo 工作区：移除 Signal 成员。
$cargoPath = Join-Path $destPath "Cargo.toml"
$cargo = [System.IO.File]::ReadAllText($cargoPath)
$cargo = [regex]::Replace($cargo, '(?m)^\s*"crates/signal",\r?\n', '')
[System.IO.File]::WriteAllText($cargoPath, $cargo, [System.Text.UTF8Encoding]::new($false))

# CI：格式化检查不再包含 signal。
Patch-Text ".github/workflows/ci.yml" " -p signal" "" -Optional

# 统一构建脚本：移除 signal 组件。
$buildReplacements = @(
    @("client / web-server / signal / client-gui", "client / web-server / client-gui"),
    @("client,client-gui,web-server,signal,web-ui", "client,client-gui,web-server,web-ui"),
    @('@("client", "client-gui", "web-server", "signal")', '@("client", "client-gui", "web-server")'),
    @('@("web-server", "signal")', '@("web-server")'),
    @('@("client", "client-gui", "web-server", "signal", "web-ui")', '@("client", "client-gui", "web-server", "web-ui")'),
    @('"可用组件：all, desktop, servers, client, client-gui, web-server, signal, web-ui"', '"可用组件：all, desktop, servers, client, client-gui, web-server, web-ui"'),
    @('@($components | Where-Object { $_ -in @("client", "client-gui", "web-server", "signal") })', '@($components | Where-Object { $_ -in @("client", "client-gui", "web-server") })'),
    @('@($plan.Components | Where-Object { $_ -in @("client", "web-server", "signal") })', '@($plan.Components | Where-Object { $_ -in @("client", "web-server") })'),
    @('if ($plan.Components -contains "signal") { $rustBinaries += "signal$exe" }', '')
)
foreach ($pair in $buildReplacements) {
    Patch-Text "scripts/build.ps1" $pair[0] $pair[1] -Optional
}

# Linux / macOS 构建脚本的产物列表。
Patch-Text "scripts/build-linux.ps1" '"web-server", "signal"' '"web-server"' -Optional
Patch-Text "scripts/build-linux.ps1" "web-server/signal/GUI" "web-server/GUI" -Optional
Patch-Text "scripts/build.macos.sh" " target/`$PROFILE/signal" "" -Optional
Patch-Text "scripts/build.macos.sh" "web-server signal ipc-probe" "web-server ipc-probe" -Optional

# 环境信息脱敏：把内部网段、用户名、旧域名替换为文档示例值。
$sanitizeMap = [ordered]@{}
# 仅内部使用的替换（真实 IP / 用户名 / 测试口令）放在 docs/internal/sanitize.txt，
# 每行 `old=>new`；公开脚本不包含这些值。
$internalSanitize = Join-Path $root "docs/internal/sanitize.txt"
if (Test-Path -LiteralPath $internalSanitize) {
    Get-Content -LiteralPath $internalSanitize | ForEach-Object {
        $line = $_.Trim()
        if (-not $line -or $line.StartsWith('#')) { return }
        $parts = $line -split '=>', 2
        if ($parts.Count -eq 2) { $sanitizeMap[$parts[0].Trim()] = $parts[1].Trim() }
    }
}
# 公开替换映射（对所有文本文件生效，在内部 sanitize 之后再跑）：
# 内部基础设施域名统一替换为文档示例地址；taromesh.com 是公开的社区默认
# 信令域名，必须原样保留，确保从 GitHub 构建出的客户端能直接连上社区服务器。
$publicReplace = [ordered]@{
    'wss://signal.example.com:8081/ws' = 'wss://signal.example.com:8081/ws'
    'wss://signal.example.com'         = 'wss://signal.example.com'
    'wss://signal-bj.example.com:8081/ws' = 'wss://signal-bj.example.com:8081/ws'
    'signal.example.com'               = 'signal.example.com'
    'signal-bj.example.com'               = 'signal-bj.example.com'
    'signal-gm.example.com'               = 'signal-gm.example.com'
    'signal-hk.example.com'               = 'signal-hk.example.com'
    'signal-pub.example.com'              = 'signal-pub.example.com'
    'update.example.com'           = 'update.example.com'
    # 兜底：任何残留的 *.example.com（含大小写混合）都改成示例域名。
    'example.com'                  = 'example.com'
}
$textExt = @(
    ".rs", ".toml", ".md", ".txt", ".ini", ".conf", ".yml", ".yaml", ".ps1",
    ".sh", ".py", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".json",
    ".css", ".html", ".kt", ".swift", ".xml", ".gradle", ".kts", ".sql",
    ".entitlements", ".plist", ".pbxproj", ".xcconfig"
)
Get-ChildItem -LiteralPath $destPath -Recurse -File | ForEach-Object {
    $rel = ($_.FullName.Substring($destPath.Length + 1) -replace '\\', '/')
    if ($rel -like 'vendor/*' -or $rel -like 'node_modules/*') { return }
    if ($textExt -notcontains $_.Extension.ToLowerInvariant()) { return }
    $txt = [System.IO.File]::ReadAllText($_.FullName)
    $orig = $txt
    foreach ($k in $sanitizeMap.Keys) { $txt = $txt.Replace($k, $sanitizeMap[$k]) }
    # 内部域名 -> 公开示例域名（放在 sanitize 之后，确保不被内部规则抢先替换）。
    # 忽略大小写，避免测试里的 signal-gm.example.com 这类混合大小写漏网。
    foreach ($k in $publicReplace.Keys) {
        $txt = [regex]::Replace($txt, [regex]::Escape($k), $publicReplace[$k], [System.Text.RegularExpressions.RegexOptions]::IgnoreCase)
    }
    # 198.18.0.X.Y 映射到 198.18.X.Y（保留网段结构，避免把不同测试网段折叠成同一个）。
    $txt = [regex]::Replace($txt, '192\.168\.(\d{1,3})\.(\d{1,3})', '198.18.$1.$2')
    $txt = $txt.Replace('198.18.0.', '198.18.0.')
    if ($txt -ne $orig) {
        [System.IO.File]::WriteAllText($_.FullName, $txt, [System.Text.UTF8Encoding]::new($false))
    }
}

# 社区默认信令校验：公开树里的默认值必须是 wss://ws.taromesh.com/ws。
$communitySignal = 'wss://ws.taromesh.com/ws'
$signalChecks = @(
    @{ Rel = 'crates/appconfig/src/lib.rs'; Needle = ('signal: "' + $communitySignal + '"') }
    @{ Rel = 'scripts/prepare-android-resources.sh'; Needle = $communitySignal }
    @{ Rel = 'scripts/prepare-ios-resources.sh'; Needle = $communitySignal }
    @{ Rel = 'scripts/build.android.ps1'; Needle = $communitySignal }
    @{ Rel = 'scripts/build.ios.sh'; Needle = $communitySignal }
    @{ Rel = 'scripts/build.macos-app.sh'; Needle = $communitySignal }
    @{ Rel = 'scripts/package-ios-ipa.sh'; Needle = $communitySignal }
    @{ Rel = 'scripts/package.macos.sh'; Needle = $communitySignal }
)
foreach ($check in $signalChecks) {
    $checkPath = Join-Path $destPath $check.Rel
    if (-not (Test-Path -LiteralPath $checkPath)) {
        throw "开源发布树缺少文件：$($check.Rel)"
    }
    if (-not ([System.IO.File]::ReadAllText($checkPath)).Contains($check.Needle)) {
        throw "开源发布树中的默认信令不是 ${communitySignal}：$($check.Rel)"
    }
}

# 公开说明：让社区明确 Signal 不在开源发布物中。
$notice = @'
# 开源发布物说明

这是 TaroMesh 的**开源发布树**，由 `scripts/export-open-source.ps1` 从开发工作区生成。

为保护内部基础设施与多节点部署能力，本发布物**有意不包含**：

- `crates/signal/`：多节点 / 分布式部署使用的 Signal 服务端；
- `docs/internal/`：内部调试、环境、E2E 报告与迁移记录；
- 内部 E2E / 调试 / 运维脚本；
- 证书、私钥、Token、SQLite 数据库、构建产物与本地环境文件。

**独立部署（二级模式）不需要 Signal**：`web-server` 自带 `/ws` 控制通道，
客户端把 `[Service] control_server_url` 指向自建 `web-server` 即可。

如果你需要多节点 / 分布式信令，请联系维护者获取单独授权或部署方案。
'@
[System.IO.File]::WriteAllText((Join-Path $destPath "OPEN_SOURCE_DISTRIBUTION.md"), $notice, [System.Text.UTF8Encoding]::new($false))

# ---- 敏感信息扫描 ---------------------------------------------------------
$secretPatterns = @(
    '-----BEGIN (RSA |EC |OPENSSH )?PRIVATE KEY-----',
    'admin_password=admin',
    'system_server_password=system',
    'password=123456',
    '192\.168\.',
    '111\.167\.',
    'taromesh'
)
# 个人账号 / 内网域名等只在内部资料中维护，避免把它们写进公开脚本。
$internalPatterns = Join-Path $root "docs/internal/secret-patterns.txt"
if (Test-Path -LiteralPath $internalPatterns) {
    $secretPatterns += Get-Content -LiteralPath $internalPatterns |
        Where-Object { $_ -and -not $_.TrimStart().StartsWith('#') } |
        ForEach-Object { $_.Trim() }
}
$scanExt = @(
    ".rs", ".toml", ".lock", ".md", ".txt", ".ini", ".conf", ".yml", ".yaml",
    ".ps1", ".sh", ".py", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".json", ".css", ".html",
    ".kt", ".swift", ".xml", ".gradle", ".kts", ".sql", ".env", ".example",
    ".entitlements", ".plist", ".pbxproj", ".xcconfig"
)
$hits = New-Object System.Collections.Generic.List[string]
Get-ChildItem -LiteralPath $destPath -Recurse -File | ForEach-Object {
    if ($scanExt -notcontains $_.Extension.ToLowerInvariant()) { return }
    $rel = ($_.FullName.Substring($destPath.Length + 1) -replace '\\', '/')
    if ($rel -eq 'scripts/export-open-source.ps1') { return }
    if ($rel -like 'vendor/*') { return }
    $txt = [System.IO.File]::ReadAllText($_.FullName)
    foreach ($pat in $secretPatterns) {
        if ($txt -match $pat) {
            $hits.Add(($rel + " :: " + $pat))
        }
    }
}
$keyFiles = Get-ChildItem -LiteralPath $destPath -Recurse -File -Include *.key,*.pem,*.pfx,*.p12,*.token -ErrorAction SilentlyContinue
foreach ($k in $keyFiles) {
    $hits.Add(($k.FullName.Substring($destPath.Length + 1) + " :: 私钥/令牌文件"))
}
if ($hits.Count -gt 0) {
    Write-Host ""
    Write-Host "敏感信息扫描失败，未生成可发布树：" -ForegroundColor Red
    $hits | Sort-Object -Unique | ForEach-Object { Write-Host "  - $_" -ForegroundColor Yellow }
    exit 1
}

Write-Host ""
Write-Host "开源发布树已生成：$destPath" -ForegroundColor Green
Write-Host "  复制文件：$copied"
Write-Host "  已排除：Signal 服务端、docs/internal、内部 E2E/调试脚本、证书/密钥/构建产物"
Write-Host "  敏感信息扫描：通过"
Write-Host ""
Write-Host "下一步：把该目录推送到公开仓库（不要直接推送当前工作区）。" -ForegroundColor Cyan
