#requires -Version 7.0
<#
.SYNOPSIS
  打印 TaroMesh Android App 备案所需信息（工信部 / 阿里云 / 腾讯云等备案系统口径）。

.DESCRIPTION
  自动从源码与 release keystore 提取：
    - App 名称、包名、版本、图标、支持 ABI
    - 签名证书 Subject DN、有效期
    - 证书 MD5 指纹（备案填写的「签名 MD5」，32 位十六进制，无冒号）
    - 证书 SHA-1 / SHA-256 指纹（备查；iOS 用 SHA-1）
    - RSA 公钥模数（备案填写的「公钥」，十六进制）
    - App 连接的后台域名
    - 第三方 SDK 依赖
  并列出必须人工填写的字段（主办者信息、内容分类、域名备案号等）。

  脚本**不会**打印 keystore 口令；口令只从 android/keystore.properties 读取用于解析证书。

  每次 App 更新（尤其是重新签名）后重新运行：
    pwsh -File scripts/app-filing-info-android.ps1
    # 备案专用版与测试版信令域名不同，生成备案信息时用 -SignalUrl 指定实际域名：
    pwsh -File scripts/app-filing-info-android.ps1 -SignalUrl 'wss://ws.taromesh.com:8081/ws' -OutputFile artifacts/filing/app-filing-info-android.md
    pwsh -File scripts/app-filing-info-android.ps1 -Format json

.PARAMETER Keystore
  覆盖 keystore 路径（默认取 android/keystore.properties 的 storeFile）。

.PARAMETER StorePassword
  覆盖 keystore 口令（默认取 android/keystore.properties 的 storePassword）。
  注意：命令行参数会出现在进程列表中，仅供 CI 临时覆盖使用。

.PARAMETER OutputFile
  把报告同时写入该文件（UTF-8）。

.PARAMETER Format
  输出格式：text（默认）或 json。用 -File 调用时请用 -Format json。
#>
[CmdletBinding()]
param(
    [string]$Keystore = "",
    [string]$StorePassword = "",
    [string]$OutputFile = "",
    # 备案 App 实际使用的信令域名。测试版/备案版不同，默认取源码默认值；
    # 生成备案信息时请显式传入备案版的地址（如 wss://ws.taromesh.com:8081/ws）。
    [string]$SignalUrl = "",
    [ValidateSet("text", "json")]
    [string]$Format = "text"
)

$ErrorActionPreference = "Stop"
$repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$android = Join-Path $repo "android"
$app = Join-Path $android "app"

function Read-Text([string]$path) {
    if (-not (Test-Path $path)) { return "" }
    return [System.IO.File]::ReadAllText($path)
}

function Find-Value([string]$text, [string]$pattern) {
    $m = [regex]::Match($text, $pattern, [System.Text.RegularExpressions.RegexOptions]::Multiline)
    if ($m.Success) { return $m.Groups[1].Value.Trim() }
    return ""
}

function Hex-Upper([byte[]]$bytes) {
    return ([System.BitConverter]::ToString($bytes)).Replace("-", "").ToUpperInvariant()
}

# ---------------------------------------------------------------------------
# 1. 从源码读取基础信息
# ---------------------------------------------------------------------------
$stringsXml = Read-Text (Join-Path $app "src/main/res/values/strings.xml")
$gradle = Read-Text (Join-Path $app "build.gradle.kts")
$appName = Find-Value $stringsXml '<string name="app_name">([^<]+)</string>'
# 用不依赖反斜杠的解析（跨 PowerShell/写入方式都稳定）：取 = 后第一个引号内容。
function Gradle-Value([string]$key) {
    foreach ($line in ($gradle -split [char]10)) {
        $t = $line.Trim()
        if ($t.StartsWith($key)) {
            $rest = $t.Substring($key.Length).TrimStart()
            if ($rest.StartsWith("=")) {
                $rest = $rest.Substring(1).Trim()
                if ($rest.StartsWith('"')) {
                    return $rest.Substring(1).Split('"')[0]
                } else {
                    return ($rest -split '[^0-9]')[0]
                }
            }
        }
    }
    return ""
}
$package = Gradle-Value "applicationId"
$namespace = Gradle-Value "namespace"
$versionName = Gradle-Value "versionName"
$versionCode = Gradle-Value "versionCode"
$minSdk = Gradle-Value "minSdk"
$targetSdk = Gradle-Value "targetSdk"
$compileSdk = Gradle-Value "compileSdk"

# 图标：优先 xxxhdpi launcher（备案上传用正方形、无透明背景最稳）
$iconPath = Join-Path $app "src/main/res/mipmap-xxxhdpi/ic_launcher.png"
$iconSize = ""
if (Test-Path $iconPath) {
    try {
        Add-Type -AssemblyName System.Drawing -ErrorAction Stop
        $img = [System.Drawing.Image]::FromFile($iconPath)
        $iconSize = "$($img.Width)x$($img.Height)"
        $img.Dispose()
    } catch { $iconSize = "未知（非 Windows 环境可能无法读取尺寸）" }
}

# ---------------------------------------------------------------------------
# 2. 解析 release keystore（只读取，不打印口令）
# ---------------------------------------------------------------------------
$propsFile = Join-Path $android "keystore.properties"
$props = @{}
foreach ($line in (Read-Text $propsFile) -split "\r?\n") {
    if ($line.TrimStart().StartsWith("#")) { continue }
    if ($line -match '^\s*([A-Za-z0-9_]+)\s*=\s*(.*?)\s*$') {
        $props[$Matches[1]] = $Matches[2]
    }
}

$ks = $Keystore
if (-not $ks) {
    $storeFile = ""
    if ($props.ContainsKey("storeFile")) { $storeFile = $props["storeFile"] }
    if (-not $storeFile) { throw "缺少 keystore 配置：$propsFile（需 storeFile）" }
    $ks = if ([System.IO.Path]::IsPathRooted($storeFile)) { $storeFile } else { Join-Path $android $storeFile }
}
if (-not (Test-Path $ks)) { throw "找不到 keystore：$ks" }

$pw = $StorePassword
if (-not $pw -and $props.ContainsKey("storePassword")) { $pw = $props["storePassword"] }
if (-not $pw) { throw "缺少 keystore 口令：请配置 $propsFile 的 storePassword，或用 -StorePassword 指定" }

$coll = [System.Security.Cryptography.X509Certificates.X509Certificate2Collection]::new()
$coll.Import([System.IO.File]::ReadAllBytes($ks), $pw, [System.Security.Cryptography.X509Certificates.X509KeyStorageFlags]::Exportable)
if ($coll.Count -eq 0) { throw "keystore 中没有证书：$ks" }
$cert = $coll | Where-Object { $_.HasPrivateKey } | Select-Object -First 1
if (-not $cert) { $cert = $coll[0] }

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
try {
    $rsa = $cert.PublicKey.Key
    $parms = $rsa.ExportParameters($false)
    $keySize = $parms.Modulus.Length * 8
    $modulus = Hex-Upper $parms.Modulus
    $exponent = Hex-Upper $parms.Exponent
} catch {
    $keyAlgDetail = "非 RSA 或无法导出公钥参数：$($_.Exception.Message)"
}

# ---------------------------------------------------------------------------
# 3. 域名 / 第三方 SDK
# ---------------------------------------------------------------------------
$domains = @()
# 显式传入 -SignalUrl 时它就是唯一后台域名（备案版/测试版分开时用），
# 不再叠加源码默认值/历史构建产物，避免备案表填错域名。
if ($SignalUrl) {
    $domains += $SignalUrl
} else {
    $prepScript = Read-Text (Join-Path $repo "scripts/prepare-android-resources.sh")
$m = [regex]::Match($prepScript, 'TAROMESH_SIGNAL_URL:-')
if ($m.Success) {
    $tail = $prepScript.Substring($m.Index + $m.Length)
    $u = [regex]::Match($tail, 'wss?://[^"'' }]+')
    if ($u.Success) { $domains += $u.Value }
}
# 已生成的 assets/config.ini 更准确（构建产物，存在时优先）
$builtConfig = Join-Path $app "src/main/assets/config.ini"
if (Test-Path $builtConfig) {
    $cfg = Read-Text $builtConfig
    foreach ($key in @("signal", "auto_update_url", "website_url", "control_server_url")) {
        $v = Find-Value $cfg "(?m)^\s*$key\s*=\s*(\S+)"
        if ($v -and $v -notlike "#*") { $domains += $v }
    }
}
}
$domains = @($domains | Where-Object { $_ } | Sort-Object -Unique)

$sdkDeps = @()
foreach ($line in ($gradle -split "\r?\n")) {
    if ($line -match '^\s*(implementation|debugImplementation|testImplementation)\("([^"]+)"') {
        $sdkDeps += $Matches[2]
    }
}
$sdkDeps = @($sdkDeps | Sort-Object -Unique)

# ---------------------------------------------------------------------------
# 4. 输出
# ---------------------------------------------------------------------------
$report = [ordered]@{
    "App名称" = $appName
    "包名（Android应用标识符）" = $package
    "版本号" = $versionName
    "版本构建号" = $versionCode
    "签名证书Subject" = $certSubject
    "签名证书有效期" = "$certNotBefore ~ $certNotAfter"
    "公钥算法" = $keyAlg
    "公钥位数" = $keySize
    "公钥（模数，十六进制）" = $modulus
    "公钥指数" = $exponent
    "签名MD5（证书MD5指纹）" = $certMd5
    "证书SHA1" = $certSha1
    "证书SHA256" = $certSha256
    "后台域名" = ($domains -join ", ")
    "支持ABI" = "arm64-v8a, x86_64"
    "最低/目标SDK" = "$minSdk / $targetSdk（compileSdk $compileSdk）"
    "App图标" = $iconPath
    "图标尺寸" = $iconSize
    "第三方SDK" = ($sdkDeps -join ", ")
}

$manual = @(
    "主办者信息：单位名称、统一社会信用代码、法定代表人/负责人、注册地址、通信地址、联系电话、邮箱",
    "App图标：上传 512x512 或 192x192 正方形 PNG（脚本已给出路径）",
    "App名称：$appName（备案系统内同一主办者下须唯一）",
    "App内容分类：工具类 / 网络工具类（需按实际业务在备案系统选择，并确认是否需要前置审批）",
    "App语言：简体中文、English（默认跟随系统）",
    "是否对外提供SDK：否",
    "调用的三方SDK：见上方自动提取列表；无支付/地图/推送/登录类 SDK",
    "服务域名：见上方后台域名；需确认这些域名已完成 ICP 备案且备案主体与主办者一致",
    "域名备案号：填写对应域名已有的 ICP 备案号",
    "服务器：需使用备案服务商处的云资源并申请备案服务码（阿里云 / 腾讯云等）",
    "前置审批：本 App 不含新闻、出版、教育、医疗、金融等需前置审批内容；如实际涉及请如实申报",
    "特殊说明：App 使用 Android VpnService 实现组网、内网穿透与远程桌面控制端，不含被控端；",
    "          如备案审核询问服务性质，请据实说明为「企业内部远程组网/远程运维工具」"
)

if ($Format -eq "json") {
    $obj = [ordered]@{
        autoExtracted = $report
        manualToFill = $manual
        generatedAt = (Get-Date).ToString("yyyy-MM-dd HH:mm:ss")
    }
    $json = $obj | ConvertTo-Json -Depth 6
    Write-Output $json
    if ($OutputFile) {
        $dir = Split-Path -Parent $OutputFile
        if ($dir -and -not (Test-Path $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
        [System.IO.File]::WriteAllText($OutputFile, $json + "\n", [System.Text.UTF8Encoding]::new($false))
        Write-Host "已写入：$OutputFile" -ForegroundColor Green
    }
    exit 0
}

$lines = @()
$lines += "============================================================"
$lines += " TaroMesh Android App 备案信息（自动生成 $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')）"
$lines += "============================================================"
$lines += ""
$lines += "【一、可从源码/证书自动提取，直接填写】"
$lines += ""
foreach ($key in $report.Keys) {
    $value = $report[$key]
    if ($key -eq "公钥（模数，十六进制）" -and $value.Length -gt 120) {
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
$lines += "【三、填写提示】"
$lines += "- 安卓「签名 MD5」= 上方证书 MD5（32 位十六进制，无冒号），由 apksigner 交叉验证一致。"
$lines += "- 安卓「公钥」= 上方 RSA 模数（十六进制）；备案系统若要求其他格式请用其提供的检测工具。"
$lines += "- 每次更新 App 后重新运行本脚本；若重新签名，MD5/公钥会变化，需同步更新备案信息。"
$lines += "- 详细规则：https://help.aliyun.com/zh/icp-filing/basic-icp-service/user-guide/fill-in-app-feature-information"
$lines += ""

$text = $lines -join "
"
Write-Output $text
if ($OutputFile) {
    $dir = Split-Path -Parent $OutputFile
    if ($dir -and -not (Test-Path $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    [System.IO.File]::WriteAllText($OutputFile, $text + "
", [System.Text.UTF8Encoding]::new($false))
    Write-Host "已写入：$OutputFile" -ForegroundColor Green
}
