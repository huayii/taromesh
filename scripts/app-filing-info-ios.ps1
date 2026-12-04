#requires -Version 7.0
<#
.SYNOPSIS
  打印 TaroMesh iOS App 备案所需信息（工信部 / 阿里云 / 腾讯云等备案系统口径）。

.DESCRIPTION
  从一个已签名并导出的 .ipa（或 .app）里解析 App 内嵌的分发描述文件
  (embedded.mobileprovision)，自动提取：
    - App 名称、Bundle ID、版本、部署目标
    - 签名证书 Subject DN、Team、有效期
    - 证书 SHA-1 指纹（= 腾讯云等 iOS 备案系统填写的「签名 MD5 值」，16 进制）
    - 证书 MD5 / SHA-256 指纹（备查）
    - 公钥（RSA 模数，十六进制；即备案「平台公钥」，也可用 SubjectPublicKeyInfo Base64）
    - App 内置信令域名（config.ini 的 signal=）
  并列出必须人工填写的字段（主办者信息、内容分类、域名备案号等）。

  为什么要从 .ipa 取而不是从源码取：
    备案系统要求填写的「平台公钥 / 签名 SHA-1」是**实际签名并上架的那张分发证书**，
    不是开发证书。iOS 没有 keystore 文件，证书在打包时由 Xcode 自动管理并写进
    embedded.mobileprovision，因此最权威、可复现的做法是从最终 .ipa 里解析。

  每次 App 更新（尤其重新签名/重新分发）后重新运行：
    pwsh -File scripts/app-filing-info-ios.ps1 -Ipa artifacts/ios/release/TaroMeshIOS-filing-ws.taromesh.com.ipa
    pwsh -File scripts/app-filing-info-ios.ps1 -Ipa <ipa> -SignalUrl wss://signal.example.com/ws -OutputFile artifacts/filing/app-filing-info-ios.md
    pwsh -File scripts/app-filing-info-ios.ps1 -Ipa <ipa> -Format json

.PARAMETER Ipa
  已签名的 .ipa 路径（内含 Payload/*.app/embedded.mobileprovision）。必填。
  也接受未打包的 .app 目录（读取其 embedded.mobileprovision）。

.PARAMETER SignalUrl
  备案 App 实际使用的信令域名。传入时以它为准；不传则从 .ipa 内 config.ini 读取。

.PARAMETER OutputFile
  把报告同时写入该文件（UTF-8）。

.PARAMETER Format
  输出格式：text（默认）或 json。
#>
[CmdletBinding()]
param(
    [string]$Ipa = "",
    [string]$SignalUrl = "",
    [string]$OutputFile = "",
    [ValidateSet("text", "json")]
    [string]$Format = "text"
)

$ErrorActionPreference = "Stop"
$repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

function Hex-Upper([byte[]]$bytes) {
    return ([System.BitConverter]::ToString($bytes)).Replace("-", "").ToUpperInvariant()
}

# 把 plist <dict> 的 XML 节点转成有序哈希表（key -> 元素节点）。
function Dict-FromNode($node) {
    $h = [ordered]@{}
    $last = ""
    foreach ($n in @($node.ChildNodes)) {
        if ($n.NodeType -eq "Element" -and $n.Name -eq "key") { $last = $n.InnerText; continue }
        if ($last) {
            if ($n.NodeType -eq "Element") { $h[$last] = $n }
            $last = ""
        }
    }
    return $h
}

function Read-FirstValue([string]$text, [string]$key) {
    $m = [regex]::Match($text, '(?m)^\s*' + [regex]::Escape($key) + ':\s*([^\r\n]+)')
    if ($m.Success) { return $m.Groups[1].Value.Trim().Trim([char]34, [char]39, [char]32) }
    return ""
}

# 解析 plist 布尔节点（<true/> / <false/> 没有 InnerText，Name 即 true/false）。
function Boolean-Text($node) {
    if ($null -eq $node) { return "" }
    $n = $node.Name
    if ($n -eq "true")  { return "true" }
    if ($n -eq "false") { return "false" }
    if ($node.InnerText) { return $node.InnerText }
    return ""
}

# ---------------------------------------------------------------------------
# 1. 定位并读取 embedded.mobileprovision
# ---------------------------------------------------------------------------
Add-Type -AssemblyName System.Security.Cryptography.Pkcs
$provBytes = $null

if (-not $Ipa) {
    $guess = Get-ChildItem -Path (Join-Path $repo "artifacts/ios/release") -Filter "*.ipa" -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if ($guess) { $Ipa = $guess.FullName }
}
if (-not $Ipa) { throw "请用 -Ipa 指定已签名的 .ipa（或 .app）路径" }
$Ipa = (Resolve-Path $Ipa).Path
$ipaPath = $Ipa

if (Test-Path $Ipa -PathType Container) {
    $prov = Join-Path $Ipa "embedded.mobileprovision"
    if (-not (Test-Path $prov)) { throw "该 .app 没有 embedded.mobileprovision（未签名？）：$Ipa" }
    $provBytes = [System.IO.File]::ReadAllBytes($prov)
} else {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::OpenRead($Ipa)
    try {
        $entry = $zip.Entries | Where-Object { $_.FullName -like "Payload/*.app/embedded.mobileprovision" } | Select-Object -First 1
        if (-not $entry) { throw ".ipa 中找不到 Payload/*.app/embedded.mobileprovision：$Ipa" }
        $ms = New-Object System.IO.MemoryStream
        $st = $entry.Open()
        $st.CopyTo($ms)
        $st.Close()
        $provBytes = $ms.ToArray()
    } finally { $zip.Dispose() }
}

$cms = New-Object System.Security.Cryptography.Pkcs.SignedCms
$cms.Decode($provBytes)
$plistXml = [System.Text.Encoding]::UTF8.GetString($cms.ContentInfo.Content)
$plist = [xml]$plistXml
$root = Dict-FromNode $plist.plist.dict

# ---------------------------------------------------------------------------
# 2. 解析描述文件中的签名证书、Team、Entitlements
# ---------------------------------------------------------------------------
$certNodes = @($root["DeveloperCertificates"].ChildNodes)
if ($certNodes.Count -eq 0) { throw "描述文件里没有 DeveloperCertificates" }
$certB64 = $certNodes[0].InnerText -replace '[^A-Za-z0-9+/=]', ''
$certRaw = [Convert]::FromBase64String($certB64)
$cert = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new($certRaw)

$certMd5 = Hex-Upper ([System.Security.Cryptography.MD5]::HashData($cert.RawData))
$certSha1 = $cert.Thumbprint.ToUpperInvariant()
$certSha256 = Hex-Upper ([System.Security.Cryptography.SHA256]::HashData($cert.RawData))
$certSubject = $cert.Subject
$certNotBefore = $cert.NotBefore.ToString("yyyy-MM-dd HH:mm:ss")
$certNotAfter = $cert.NotAfter.ToString("yyyy-MM-dd HH:mm:ss")
$keyAlg = $cert.PublicKey.Oid.FriendlyName
$keySize = 0
$modulus = ""
$exponent = ""
$spkiB64 = ""
try {
    $rsa = $cert.PublicKey.Key
    $parms = $rsa.ExportParameters($false)
    $keySize = $parms.Modulus.Length * 8
    $modulus = Hex-Upper $parms.Modulus
    $exponent = Hex-Upper $parms.Exponent
} catch { }
try { $spkiB64 = [Convert]::ToBase64String($cert.PublicKey.ExportSubjectPublicKeyInfo()) } catch { }

$profileName = if ($root.Contains("Name")) { $root["Name"].InnerText } else { "" }
$teamId = if ($root.Contains("TeamIdentifier")) { $root["TeamIdentifier"].InnerText } else { "" }
$teamName = if ($root.Contains("TeamName")) { $root["TeamName"].InnerText } else { "" }
$expiration = if ($root.Contains("ExpirationDate")) { $root["ExpirationDate"].InnerText } else { "" }

$ent = $null
if ($root.Contains("Entitlements")) { $ent = Dict-FromNode $root["Entitlements"] }
$appId = ""
$getTaskAllow = ""
$betaActive = ""
$neEnt = ""
$appGroups = ""
if ($ent) {
    if ($ent.Contains("application-identifier")) { $appId = $ent["application-identifier"].InnerText }
    if ($ent.Contains("get-task-allow")) { $getTaskAllow = (Boolean-Text $ent["get-task-allow"]) }
    if ($ent.Contains("beta-reports-active")) { $betaActive = (Boolean-Text $ent["beta-reports-active"]) }
    if ($ent.Contains("com.apple.developer.networking.networkextension")) { $neEnt = (@($ent["com.apple.developer.networking.networkextension"].ChildNodes) | ForEach-Object { $_.InnerText }) -join ", " }
    if ($ent.Contains("com.apple.security.application-groups")) { $appGroups = (@($ent["com.apple.security.application-groups"].ChildNodes) | ForEach-Object { $_.InnerText }) -join ", " }
}
# Bundle ID = application-identifier 去掉前缀 "<TeamID>."
$bundleId = $appId
if ($appId -and $teamId -and $appId.StartsWith($teamId + ".")) {
    $bundleId = $appId.Substring($teamId.Length + 1)
}

# ---------------------------------------------------------------------------
# 3. App 名称 / 版本 / 部署目标（从 project.yml）
# ---------------------------------------------------------------------------
$projYml = ""
$projPath = Join-Path $repo "ios/xcode-ios/project.yml"
if (Test-Path $projPath) { $projYml = [System.IO.File]::ReadAllText($projPath) }
$appName = Read-FirstValue $projYml "CFBundleDisplayName"
$versionName = Read-FirstValue $projYml "CFBundleShortVersionString"
$versionBuild = Read-FirstValue $projYml "CFBundleVersion"
$deployTarget = Read-FirstValue $projYml "iOS"

# ---------------------------------------------------------------------------
# 4. 后台域名：优先进包内 config.ini 的 signal=，其次 -SignalUrl 覆盖
# ---------------------------------------------------------------------------
$domains = @()
$configText = ""
if (Test-Path $Ipa -PathType Container) {
    $cfg = Join-Path $Ipa "config.ini"
    if (Test-Path $cfg) { $configText = [System.IO.File]::ReadAllText($cfg) }
} else {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::OpenRead($Ipa)
    try {
        $ce = $zip.Entries | Where-Object { $_.FullName -like "Payload/*.app/config.ini" } | Select-Object -First 1
        if ($ce) { $sr = New-Object System.IO.StreamReader($ce.Open()); $configText = $sr.ReadToEnd(); $sr.Close() }
    } finally { $zip.Dispose() }
}
if ($SignalUrl) {
    $domains += $SignalUrl
} else {
    $m = [regex]::Match($configText, '(?m)^\s*signal\s*=\s*(\S+)')
    if ($m.Success) { $domains += $m.Groups[1].Value }
}
$domains = @($domains | Where-Object { $_ } | Sort-Object -Unique)

# ---------------------------------------------------------------------------
# 5. 输出
# ---------------------------------------------------------------------------
$report = [ordered]@{
    "App名称" = $appName
    "Bundle ID（iOS应用标识符）" = $bundleId
    "版本号" = $versionName
    "版本构建号" = $versionBuild
    "部署目标(iOS)" = $deployTarget
    "签名描述文件" = $profileName
    "签名类型" = $(if ($getTaskAllow -eq "false") { "分发/发布（App Store / TestFlight）" } elseif ($getTaskAllow -eq "true") { "开发（Development）——不能用于上架" } else { "" })
    "beta-reports-active" = $betaActive
    "签名证书Subject" = $certSubject
    "签名证书有效期" = "$certNotBefore ~ $certNotAfter"
    "描述文件过期时间" = $expiration
    "Team ID" = $teamId
    "Team 名称" = $teamName
    "公钥算法" = $keyAlg
    "公钥位数" = $keySize
    "公钥（模数，十六进制）" = $modulus
    "公钥（SubjectPublicKeyInfo, Base64）" = $spkiB64
    "公钥指数" = $exponent
    "签名MD5（iOS 填证书 SHA-1，16进制）" = $certSha1
    "证书MD5（备查）" = $certMd5
    "证书SHA256" = $certSha256
    "Network Extension Entitlement" = $neEnt
    "App Groups" = $appGroups
    "后台域名" = ($domains -join ", ")
    "来源IPA" = $ipaPath
}

$manual = @(
    "主办者信息：单位名称、统一社会信用代码、法定代表人/负责人、注册地址、通信地址、联系电话、邮箱",
    "App图标：提交 1024x1024 无透明通道 PNG（App Store 用；备案系统如另要 512x512 可缩放导出）",
    "App名称：$appName（备案系统内同一主办者下须唯一）",
    "App内容分类：工具类 / 网络工具类（按实际业务在备案系统选择，并确认是否需要前置审批）",
    "App语言：简体中文、English（默认跟随系统）",
    "服务域名：见上方「后台域名」；须确认该域名已完成 ICP 备案且备案主体与主办者一致",
    "域名备案号：填写对应域名已有的 ICP 备案号（taromesh.com 需先备案）",
    "服务器：需使用备案服务商处的云资源并申请备案服务码（阿里云 / 腾讯云等）",
    "前置审批：本 App 不含新闻、出版、教育、医疗、金融等需前置审批内容；如实际涉及请如实申报",
    "特殊说明：App 使用 iOS Network Extension（NEPacketTunnelProvider）实现组网、内网穿透与远程桌面控制端，不含被控端；",
    "          如备案审核询问服务性质，请据实说明为「企业内部远程组网/远程运维工具」",
    "加密合规：App Store 上传后需回答出口合规（ITSAppUsesNonExemptEncryption），本 App 使用自研 VPN 加密，通常需走豁免自分类报告"
)

if ($Format -eq "json") {
    $obj = [ordered]@{
        autoExtracted = $report
        manualToFill = $manual
        generatedAt = (Get-Date).ToString("yyyy-MM-dd HH:mm:ss")
    }
    $json = $obj | ConvertTo-Json -Depth 8
    Write-Output $json
    if ($OutputFile) {
        $dir = Split-Path -Parent $OutputFile
        if ($dir -and -not (Test-Path $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
        [System.IO.File]::WriteAllText($OutputFile, $json + "`n", [System.Text.UTF8Encoding]::new($false))
        Write-Host "已写入：$OutputFile" -ForegroundColor Green
    }
    exit 0
}

$now = (Get-Date -Format "yyyy-MM-dd HH:mm:ss")
$lines = @()
$lines += "============================================================"
$lines += (" TaroMesh iOS App 备案信息（自动生成 " + $now + "）")
$lines += "============================================================"
$lines += ""
$lines += "【一、可从 .ipa / 描述文件自动提取，直接填写】"
$lines += ""
foreach ($key in $report.Keys) {
    $value = $report[$key]
    if (($key -like "公钥（模数*" -or $key -like "公钥（SubjectPublicKeyInfo*") -and "$value".Length -gt 120) {
        $lines += ("{0}:" -f $key)
        $lines += "  $value"
    } else {
        $lines += ("{0}: {1}" -f $key, $value)
    }
}
$lines += ""
$lines += "【二、必须人工填写/确认】"
$lines += ""
$index = 1
foreach ($item in $manual) {
    $lines += ("{0,2}. {1}" -f $index, $item)
    $index++
}
$lines += ""
$lines += "【三、填写提示（iOS）】"
$lines += "- 腾讯云/阿里云 iOS 备案：「签名 MD5 值」请填上方「证书 SHA-1」（16 进制，可带冒号或不带）。"
$lines += "- iOS「平台公钥」= 上方 RSA 模数（十六进制）；若表单显示空间不足，可用 SubjectPublicKeyInfo Base64。"
$lines += "- 「Bundle ID」= 上方 Bundle ID；扩展（Network Extension）不单独备案。"
$lines += "- 本报告从最终 .ipa 的 embedded.mobileprovision 解析，签名证书即实际上架的 Apple Distribution 证书。"
$lines += "- 每次更新 App 后重新运行本脚本；若重新生成分发证书，SHA-1 会变化，需同步更新备案信息。"
$lines += "- 参考：https://cloud.tencent.com/document/product/243/97789"
$lines += ""

$text = $lines -join "`n"
Write-Output $text
if ($OutputFile) {
    $dir = Split-Path -Parent $OutputFile
    if ($dir -and -not (Test-Path $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    [System.IO.File]::WriteAllText($OutputFile, $text + "`n", [System.Text.UTF8Encoding]::new($false))
    Write-Host "已写入：$OutputFile" -ForegroundColor Green
}
