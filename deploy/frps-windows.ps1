<#
  在【公网服务器】（Windows）上部署 frps。
  需以管理员身份运行。

  用法：
    powershell -ExecutionPolicy Bypass -File frps-windows.ps1 -Token <TOKEN> [-ControlPort 7001] [-HttpsPort 8443]

  优先使用 Docker；没有 Docker 时下载二进制并用计划任务开机自启。
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Token,
    [int]$ControlPort = 7001,
    [int]$HttpsPort = 8443,
    [string]$FrpVersion = 'v0.61.1'
)

$ErrorActionPreference = 'Stop'
$dir = 'C:\frp'
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$config = Join-Path $dir 'frps.toml'

Write-Host "== 写入 $config =="
$lines = @(
    "bindPort = $ControlPort",
    '',
    'auth.method = "token"',
    "auth.token = `"$Token`"",
    '',
    "allowPorts = [{ single = $HttpsPort }]",
    '',
    'log.to = "console"',
    'log.level = "info"'
)
# 必须写 UTF-8 无 BOM：带 BOM 时 frps 会按 YAML 解析并报
# "cannot unmarshal string into Go value of type v1.ServerConfig"
$text = ($lines -join "`r`n") + "`r`n"
[IO.File]::WriteAllText($config, $text, (New-Object Text.UTF8Encoding($false)))
Get-Content $config

Write-Host '== 放行 Windows 防火墙 =='
foreach ($port in @($ControlPort, $HttpsPort)) {
    $name = "frps-$port"
    if (-not (Get-NetFirewallRule -DisplayName $name -ErrorAction SilentlyContinue)) {
        New-NetFirewallRule -DisplayName $name -Direction Inbound -Protocol TCP -LocalPort $port -Action Allow | Out-Null
        Write-Host "  已添加规则 $name"
    }
    else { Write-Host "  规则已存在 $name" }
}

if (Get-Command docker -ErrorAction SilentlyContinue) {
    Write-Host '== 使用 Docker 启动 frps =='
    $image = "fatedier/frps:$FrpVersion"
    docker rm -f frps 2>$null | Out-Null
    $args = @('run', '-d', '--name', 'frps', '--restart', 'unless-stopped',
        '-p', "${ControlPort}:${ControlPort}", '-p', "${HttpsPort}:${HttpsPort}",
        '-v', "${config}:/etc/frp/frps.toml:ro", $image, "-c", "/etc/frp/frps.toml")
    docker @args | Out-Null
    if ($LASTEXITCODE -ne 0) {
        Write-Host '  官方镜像失败，改用国内镜像源'
        $mirror = "docker.1panel.live/fatedier/frps:$FrpVersion"
        docker pull $mirror | Out-Null
        docker tag $mirror $image
        docker @args | Out-Null
    }
    Start-Sleep -Seconds 3
    docker ps --filter name=frps --format '  {{.Names}} {{.Status}} {{.Ports}}'
}
else {
    Write-Host '== 未安装 Docker，使用二进制 + 计划任务 =='
    $zip = Join-Path $dir 'frp.zip'
    $base = "https://github.com/fatedier/frp/releases/download/$FrpVersion/frp_$($FrpVersion.TrimStart('v'))_windows_amd64.zip"
    $downloaded = $false
    foreach ($url in @($base, "https://ghfast.top/$base", "https://gh-proxy.com/$base")) {
        try {
            Invoke-WebRequest $url -OutFile $zip -UseBasicParsing -TimeoutSec 180
            Write-Host "  下载成功: $url"
            $downloaded = $true
            break
        }
        catch { Write-Host "  下载失败: $url" }
    }
    if (-not $downloaded) { throw 'frp 下载失败，请手动下载后解压到 C:\frp' }

    Expand-Archive $zip -DestinationPath $dir -Force
    $exe = (Get-ChildItem $dir -Recurse -Filter frps.exe | Select-Object -First 1).FullName
    Write-Host "  frps.exe: $exe"

    schtasks /create /tn frps /tr "`"$exe`" -c `"$config`"" /sc onstart /ru SYSTEM /f | Out-Null
    schtasks /run /tn frps | Out-Null
    Start-Sleep -Seconds 4
}

Write-Host '== 自检：监听端口 =='
Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue |
    Where-Object { $_.LocalPort -in @($ControlPort, $HttpsPort) } |
    Select-Object LocalAddress, LocalPort | Format-Table -AutoSize

Write-Host '完成。下一步：'
Write-Host "  1) 云厂商安全组放行 $ControlPort/tcp 与 $HttpsPort/tcp"
Write-Host '  2) DNS 把业务域名解析到本机公网 IP'
Write-Host '  3) 内网 frpc 会自动连上来（日志出现 start proxy success）'