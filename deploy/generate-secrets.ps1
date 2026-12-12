#!/usr/bin/env pwsh
#Requires -Version 5.1
<#
  一次性初始化本机部署环境（可重复执行，已存在的密钥不会覆盖）。

  用法（在仓库根目录）：
    pwsh deploy/generate-secrets.ps1 -Domain obv.example.com -FrpServer 203.0.113.10

  做的事：
    1. 生成 secrets/api-keys        （平台 API Key，虽已停用但仍被 sync.py 读取校验）
    2. 生成 secrets/digital-jwt-key （HS256 共享密钥，需与数字平台一致才可用，存在则保留）
    3. 生成 secrets/grafana-password
    4. 生成 frp token（若 .env 尚未填写）
    5. 由 .env.example 生成 .env 并替换域名 / 服务器 / token
    6. Windows 下收紧 secrets/ 的 ACL
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Domain,
    [Parameter(Mandatory = $true)][string]$FrpServer,
    [int]$FrpPort = 7001,
    [string]$FrpToken = '',
    [switch]$Force
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    $secrets = Join-Path $root 'secrets'
    New-Item -ItemType Directory -Force -Path $secrets | Out-Null

    function New-Hex([int]$bytes) {
        $buffer = New-Object byte[] $bytes
        $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
        $rng.GetBytes($buffer); $rng.Dispose()
        ($buffer | ForEach-Object { $_.ToString('x2') }) -join ''
    }

    function Write-Secret([string]$name, [string]$value, [switch]$Overwrite) {
        $path = Join-Path $secrets $name
        if ((Test-Path $path) -and -not $Overwrite) {
            Write-Host "  保留已有: secrets/$name"
            return
        }
        [IO.File]::WriteAllText($path, $value, (New-Object Text.UTF8Encoding($false)))
        Write-Host "  已生成  : secrets/$name"
    }

    if (-not $FrpToken) { $FrpToken = New-Hex 24 }

    Write-Host '== 1/4 生成密钥 =='
    Write-Secret 'api-keys' ("obv-backend " + (New-Hex 32) + "`n") -Overwrite:$Force
    # 数字平台密钥：已存在时绝不覆盖，否则 JWT 会立即失效
    Write-Secret 'digital-jwt-key' (New-Hex 34)
    Write-Secret 'grafana-password' (New-Hex 16) -Overwrite:$Force

    Write-Host '== 2/4 生成 .env =='
    $example = Join-Path $root '.env.example'
    if (-not (Test-Path $example)) { throw '缺少 .env.example' }
    $envPath = Join-Path $root '.env'
    if ((Test-Path $envPath) -and -not $Force) {
        Write-Host '  .env 已存在，跳过（需要重写请加 -Force）'
    }
    else {
        $text = Get-Content $example -Raw
        $text = $text -replace 'OBV_PUBLIC_DOMAIN=.*', "OBV_PUBLIC_DOMAIN=$Domain"
        $text = $text -replace 'OBV_FRP_SERVER=.*', "OBV_FRP_SERVER=$FrpServer"
        $text = $text -replace 'OBV_FRP_PORT=.*', "OBV_FRP_PORT=$FrpPort"
        $text = $text -replace 'OBV_FRP_TOKEN=.*', "OBV_FRP_TOKEN=$FrpToken"
        $text = $text -replace 'OBV_WATCH_URL=.*', "OBV_WATCH_URL=https://${Domain}:8443/health"
        [IO.File]::WriteAllText($envPath, $text, (New-Object Text.UTF8Encoding($false)))
        Write-Host '  已生成  : .env'
    }

    Write-Host '== 3/4 收紧 secrets 权限（仅 Windows）=='
    if ($IsWindows -or $env:OS -eq 'Windows_NT') {
        # 先切断父目录继承，再授予"当前用户 + SYSTEM + Administrators"。
        # 注意不能对文件使用 (OI)(CI)，否则会产生空 ACL 导致容器无法读取。
        $user = "$env:COMPUTERNAME\$env:USERNAME"
        icacls $secrets /inheritance:r /grant:r "${user}:(OI)(CI)F" "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" | Out-Null
        Write-Host '  已收紧  : secrets/ ACL'
    }
    else {
        chmod 600 $envPath
        chmod 700 $secrets 2>$null
        Get-ChildItem $secrets -File | ForEach-Object { chmod 600 $_.FullName 2>$null }
        Write-Host '  已收紧  : secrets/ 权限'
    }

    Write-Host '== 4/4 完成 =='
    Write-Host ''
    Write-Host "  域名      : $Domain"
    Write-Host "  frp 服务器: $FrpServer`:$FrpPort"
    Write-Host "  frp token 保存在 .env 中"
    Write-Host ''
    Write-Host '  下一步：'
    Write-Host "   1) 在公网服务器执行 deploy/frps-linux.sh（或 deploy/frps-windows.ps1）"
    Write-Host "      并传入同一个 OBV_FRP_TOKEN"
    Write-Host "   2) 把 TLS 证书放到 secrets/tls/fullchain.pem 与 privkey.pem"
    Write-Host "   3) 确认 DNS: $Domain -> $FrpServer"
    Write-Host '   4) docker compose up -d --build'
    Write-Host '   5) pwsh deploy/verify.ps1'
}
finally {
    Pop-Location
}