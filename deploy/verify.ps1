<#
  部署自检：验证内网栈、frp 隧道、公网 HTTPS、证书与响应头。

  用法（仓库根目录）：
    pwsh deploy/verify.ps1
    pwsh deploy/verify.ps1 -Domain obv.example.com
    pwsh deploy/verify.ps1 -Domain obv.example.com -JwtToken <Bearer>

  公网端口从 .env 的 OBV_PUBLIC_PORT 读取（默认 8443）。

  退出码 0 表示全部通过。
#>
[CmdletBinding()]
param(
    [string]$Domain = '',
    [string]$JwtToken = '',
    [int]$PublicPort = 0
)

$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root

$failures = 0
function Check([string]$name, [scriptblock]$test) {
    try {
        $detail = & $test
        if ($null -eq $detail -or $detail -eq '') { $detail = 'ok' }
        Write-Host ("  [PASS] {0,-34} {1}" -f $name, $detail) -ForegroundColor Green
    }
    catch {
        $script:failures++
        Write-Host ("  [FAIL] {0,-34} {1}" -f $name, $_.Exception.Message) -ForegroundColor Red
    }
}

try {
    $envPath = Join-Path $root '.env'
    $settings = @{}
    if (Test-Path $envPath) {
        Get-Content $envPath | ForEach-Object {
            if ($_ -match '^\s*([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*)$') {
                $settings[$matches[1]] = $matches[2].Trim()
            }
        }
    }
    if (-not $Domain) { $Domain = $settings['OBV_PUBLIC_DOMAIN'] }
    $lan = $settings['OBV_HTTPS_BIND'] ?? '127.0.0.1'
    if (-not $PublicPort) { $PublicPort = [int]($settings['OBV_PUBLIC_PORT'] ?? 8443) }
    $publicBase = if ($PublicPort -eq 443) { "https://$Domain" } else { "https://${Domain}:$PublicPort" }

    Write-Host '== 1. 配置文件 =='
    Check '.env 存在' { if (-not (Test-Path $envPath)) { throw '缺少 .env' }; 'ok' }
    Check 'COMPOSE_FILE 含 override' {
        $value = $settings['COMPOSE_FILE']
        if (-not $value) { throw 'COMPOSE_FILE 未设置' }
        if ($value -notmatch 'compose\.override\.yaml') { throw '未包含 compose.override.yaml，本地覆盖会失效' }
        $value
    }
    Check 'secrets 密钥齐全' {
        $need = @('api-keys', 'digital-jwt-key', 'grafana-password', 'tls/fullchain.pem', 'tls/privkey.pem')
        $missing = $need | Where-Object { -not (Test-Path (Join-Path $root "secrets/$_")) }
        if ($missing) { throw ("缺少: " + ($missing -join ', ')) }
        'ok'
    }

    Write-Host '== 2. 容器 =='
    Check 'compose 容器运行中' {
        $text = (docker compose --profile monitoring ps --format '{{.Name}} {{.Status}}' 2>&1) -join "`n"
        $required = @('gateway', 'map-align', 'etcd', 'redis', 'caddy', 'frpc', 'tunnel-watch')
        $missing = $required | Where-Object { $text -notmatch $_ }
        if ($missing) { throw ("未运行: " + ($missing -join ', ')) }
        "$($required.Count) 个核心容器在运行"
    }
    Check 'frpc 隧道已建立' {
        $events = docker compose logs --no-color --tail 300 frpc 2>&1
        if ($LASTEXITCODE) { throw '无法读取 frpc 日志' }
        $latest = $events | Where-Object {
            $_ -match 'start proxy success|start error|connect to server error|login to server failed|try to connect to server|control is closed'
        } | Select-Object -Last 1
        if (-not $latest -or $latest -notmatch 'start proxy success') {
            throw 'frpc 最近一次连接未确认成功，请核查控制端口和公网探测'
        }
        'start proxy success'
    }

    Write-Host '== 3. 内网入口 =='
    $direct = @('--noproxy','*','--resolve',"${Domain}:${PublicPort}:$lan",'-m','10')
    Check "LAN HTTPS /health" {
        $response = curl.exe @direct -fsS "$publicBase/health" | ConvertFrom-Json
        if ($response.status -ne 'ok') { throw "status=$($response.status)" }
        'status=ok'
    }
    Check '无凭证应被拒绝' {
        $code = curl.exe @direct -sS -o NUL -w '%{http_code}' -H 'Content-Type: application/json' -d '{}' "$publicBase/api/map-align/v1/align" 2>$null
        if ($code -ne '401') { throw "期望 401，实际 $code" }
        "HTTP $code"
    }

    Check 'LAN Grafana HTTPS' {
        $health = curl.exe @direct -fsS "$publicBase/grafana/api/health" | ConvertFrom-Json
        if ($health.database -ne 'ok') { throw 'Grafana unavailable' }
        'database=ok'
    }
    Check 'No HTTP port publications' {
        $ports = docker compose --profile monitoring ps --format '{{.Ports}}'
        if ($LASTEXITCODE -or ($ports -match ':(8765|3001|9080|9180|6379|2379)->')) { throw 'Check port bindings' }
        'OK'
    }

    if ($Domain) {
        $wan = @('--noproxy','*','--connect-to',"${Domain}:${PublicPort}:$($settings['OBV_FRP_SERVER']):$PublicPort")
        Check 'Public Grafana blocked' {
            $code = curl.exe @wan -sS -o NUL -w '%{http_code}' -m 15 "$publicBase/grafana/api/health"
            if ($code -ne '404') { throw "Unexpected HTTP $code" }
            'HTTP 404'
        }
        Write-Host "== 4. 公网入口 ($publicBase) =="
        Check 'DNS 解析' {
            $records = Resolve-DnsName $Domain -Type A -ErrorAction Stop | Where-Object { $_.IPAddress }
            if (-not $records) { throw '没有 A 记录' }
            ($records | ForEach-Object { $_.IPAddress }) -join ', '
        }
        Check '公网 /health' {
            $result = curl.exe @wan -sS -o NUL -w '%{http_code} %{ssl_verify_result}' -m 20 "$publicBase/health" 2>$null
            $parts = ($result -split '\s+')
            if ($parts[0] -ne '200') { throw "HTTP $($parts[0])" }
            if ($parts[1] -ne '0') { throw "证书校验失败 code=$($parts[1])" }
            'HTTP 200，证书校验通过'
        }
        Check '响应头无代理标识' {
            $headers = (curl.exe @wan -sS -D - -o NUL -m 20 "$publicBase/health" 2>&1) -join "`n"
            if ($LASTEXITCODE -or $headers -notmatch '(?m)^HTTP/\S+\s+200\b') {
                throw '公网未返回 HTTP 200，无法验证响应头'
            }
            foreach ($leak in @('Via:', 'Server:')) {
                if ($headers -match "(?m)^$leak") { throw "响应头泄露 $leak" }
            }
            '无 Via / Server'
        }
        Check '证书剩余有效期' {
            $pem = (Join-Path $root 'secrets/tls/fullchain.pem')
            if (-not (Test-Path $pem)) { throw '缺少证书文件' }
            $dump = (certutil -dump $pem 2>&1) -join "`n"
            $match = [regex]::Match($dump, 'NotAfter:\s*(.+)')
            if (-not $match.Success) { throw '无法解析到期时间' }
            $expires = [datetime]::Parse($match.Groups[1].Value.Trim())
            $days = [math]::Round(($expires - (Get-Date)).TotalDays, 1)
            if ($days -le 0) { throw "证书已过期 ($expires)" }
            if ($days -lt 14) { throw "证书仅剩 $days 天，请尽快续期 ($expires)" }
            "剩余 $days 天（$($expires.ToString('yyyy-MM-dd'))）"
        }
        if ($JwtToken) {
            Check '业务接口（Bearer）' {
                $body = '{"reference":{"pgm_name":"a.pgm","pgm_base64":"","yaml_text":""},"moving":{"pgm_name":"b.pgm","pgm_base64":"","yaml_text":""},"reference_grid_pose_in_obv":{"x_m":0,"y_m":0,"yaw_rad":0}}'
                $file = Join-Path ([IO.Path]::GetTempPath()) 'verify-body.json'
                [IO.File]::WriteAllText($file, $body, (New-Object Text.UTF8Encoding($false)))
                $code = curl.exe @wan -sS -o NUL -w '%{http_code}' -H "Authorization: Bearer $JwtToken" -H 'Content-Type: application/json' --data-binary "@$file" -m 60 "$publicBase/api/map-align/v1/align" 2>$null
                # 400/422 说明鉴权已通过（业务参数故意非法）
                if ($code -in @('401', '404')) { throw "鉴权失败 HTTP $code" }
                "鉴权通过（HTTP $code）"
            }
        }
    }

    Write-Host ''
    if ($failures -eq 0) {
        Write-Host '全部检查通过。' -ForegroundColor Green
    }
    else {
        Write-Host "$failures 项检查未通过。" -ForegroundColor Red
    }
}
finally {
    Pop-Location
}
if ($failures -gt 0) { exit 1 }
