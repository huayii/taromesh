# 开发期自签证书生成（CA + 服务器证书）
#
# 用途：为 Signal（WSS）与 Web-Server（HTTPS）生成本地 TLS 证书，客户端/
# 组件用 CA 证书（dev-ca.crt）做信任锚，即可与自签服务正常握手。
#
# 幂等：目标文件已存在则跳过；需要重新签发时加 -Force。
#
# 用法：
#   pwsh -File scripts/gen-dev-certs.ps1
#   pwsh -File scripts/gen-dev-certs.ps1 -Force -Days 3650
param(
    [string]$OutDir = (Join-Path $PSScriptRoot '..' 'certs'),
    [int]$Days = 825,
    [switch]$Force,
    # 额外写进 SAN 的 IP/域名（例如局域网部署地址）。
    # 默认只包含本机回环与示例域名；内网地址请通过 -ExtraNames 或环境变量
    # TAROMESH_DEV_CERT_EXTRA_NAMES（逗号分隔）注入，不要写进仓库。
    [string[]]$ExtraNames = @(
        '127.0.0.1',
        '::1',
        'localhost',
        'test.domain',
        '*.test.domain',
        '*.example.com',
        '198.18.243.1',
        '198.18.18.5',
        '*.example.com',
        '*.signal-bj.example.com',
        '*.gz.example.com',
        '*.signal-gm.example.com',
        '*.signal-hk.example.com',
        'nodedock.dev',
        'nodedock.net',
        '*.bj.nodedock.net',
        '*.gz.nodedock.net',
        '*.gm.nodedock.net',
        '*.hk.nodedock.net',
        '*.nodedock.net',
        'taromesh.com',
        '*.taromesh.com',
        '*.bj.taromesh.com',
        '*.gz.taromesh.com',
        '*.gm.taromesh.com',
        '*.hk.taromesh.com',
        'internetsir.com',
        '*.internetsir.com',
        '198.18.243.138',
        '198.18.243.149',
        '198.18.243.174'
    )
)

$ErrorActionPreference = 'Stop'
if ($env:TAROMESH_DEV_CERT_EXTRA_NAMES) {
    $ExtraNames += $env:TAROMESH_DEV_CERT_EXTRA_NAMES -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ }
}
$openssl = (Get-Command openssl -ErrorAction SilentlyContinue)?.Source
if (-not $openssl) { throw '未找到 openssl，请先安装（Windows 可用 msys2/git 自带版本）并加入 PATH' }

$OutDir = [System.IO.Path]::GetFullPath($OutDir)
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$caKey = Join-Path $OutDir 'dev-ca.key'
$caCrt = Join-Path $OutDir 'dev-ca.crt'
$srvKey = Join-Path $OutDir 'dev-server.key'
$srvCrt = Join-Path $OutDir 'dev-server.crt'
$srvCsr = Join-Path $OutDir 'dev-server.csr'

if (-not $Force -and (Test-Path $caCrt) -and (Test-Path $srvCrt)) {
    Write-Host "证书已存在，跳过（如需重签加 -Force）：$OutDir"   
    exit 0
}

# SAN：localhost + 回环 + 附加地址；开发期一并签 clientAuth 方便本机互调。
$san = @('DNS:localhost', 'IP:127.0.0.1', 'IP:::1')
$extraIp = $ExtraNames | Where-Object { $_ -match '^\d{1,3}(\.\d{1,3}){3}$' }
$extraDns = $ExtraNames | Where-Object { $_ -notmatch '^\d{1,3}(\.\d{1,3}){3}$' }
$san += ($extraIp | ForEach-Object { "IP:$_" })
$san += ($extraDns | ForEach-Object { "DNS:$_" })

Push-Location $OutDir
try {
    # 1) 根 CA：basicConstraints CA:TRUE + keyCertSign，才能签发服务器证书。
    & $openssl req -x509 -newkey rsa:2048 -nodes `
        -keyout $caKey -out $caCrt -days $Days -sha256 `
        -subj '/CN=TaroMesh Dev CA/O=TaroMesh Dev' `
        -addext 'basicConstraints=critical,CA:TRUE,pathlen:0' `
        -addext 'keyUsage=critical,keyCertSign,cRLSign' 2>$null
    if ($LASTEXITCODE -ne 0) { throw '生成 CA 失败' }

    # 2) 服务器 CSR。
    & $openssl req -newkey rsa:2048 -nodes `
        -keyout $srvKey -out $srvCsr -sha256 `
        -subj '/CN=localhost/O=TaroMesh Dev' 2>$null
    if ($LASTEXITCODE -ne 0) { throw '生成服务器 CSR 失败' }

    # 3) 用 CA 签发，SAN 写进扩展（现代客户端只认 SAN，不再回落 CN）。
    $extFile = Join-Path $OutDir 'server-ext.cnf'
    @(
        'basicConstraints=CA:FALSE'
        'keyUsage=digitalSignature,keyEncipherment'
        'extendedKeyUsage=serverAuth,clientAuth'
        "subjectAltName=$($san -join ',')"
    ) | Set-Content -Path $extFile -Encoding ascii

    & $openssl x509 -req -in $srvCsr -CA $caCrt -CAkey $caKey -CAcreateserial `
        -out $srvCrt -days $Days -sha256 -extfile $extFile 2>$null
    if ($LASTEXITCODE -ne 0) { throw '签发服务器证书失败' }
} finally {
    Pop-Location
    Remove-Item $extFile, $srvCsr -Force -ErrorAction SilentlyContinue
}

Write-Host ''
Write-Host '开发证书已生成：'
foreach ($f in @($caCrt, $caKey, $srvCrt, $srvKey)) {
    Write-Host ("  {0,-22} {1}" -f (Split-Path $f -Leaf), $f)
}
Write-Host ''
Write-Host '服务器证书 SAN：'
(& $openssl x509 -in $srvCrt -noout -ext subjectAltName) | ForEach-Object { "  $_" }
Write-Host ''
Write-Host '用法：'
Write-Host '  Signal    : $env:SIGNAL_TLS_CERT_FILE / $env:SIGNAL_TLS_KEY_FILE'
Write-Host '  Web-Server: $env:WEB_TLS_CERT_FILE  / $env:WEB_TLS_KEY_FILE'
Write-Host '  客户端信任: $env:TAROMESH_SIGNAL_CA_FILE = dev-ca.crt'

# PEM 导出产物（HTTPS/WSS 服务器直接可用）
$srvKeyPem       = Join-Path $OutDir 'dev-server-key.pem'
$srvFullchainPem = Join-Path $OutDir 'dev-server-fullchain.pem'
# PEM 导出
Copy-Item $srvKey -Destination $srvKeyPem -Force
$fullchain = (Get-Content -Raw $srvCrt) + (Get-Content -Raw $caCrt)
[System.IO.File]::WriteAllText($srvFullchainPem, $fullchain, [System.Text.Encoding]::ASCII)

Write-Host "  HTTPS证书文件: Http.cert_file = $srvFullchainPem"
Write-Host "  HTTPS私钥文件: Http.cert_file = $srvKeyPem"    