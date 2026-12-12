# 部署与运维手册

本文档描述**当前实际运行**的部署形态，包含换服务器、换主机时的完整迁移步骤，以及部署过程中踩过的坑。

> 相关文档：[平台总览](../README.md)、[HTTP API](../services/algorithms/map-align/docs/API.md)、[OpenAPI](../services/algorithms/map-align/docs/openapi.yaml)、[数字平台 JWT](./digital-jwt.md)、[监控](./monitoring.md)

---

## 1. 架构

```
调用方
  │ https://<OBV_PUBLIC_DOMAIN>:<OBV_PUBLIC_PORT>   ← 本环境 8443（443 被出口策略干扰）
  ▼
公网服务器（frps）
  │ 加密隧道 :OBV_FRP_PORT（默认 7001，token 认证）
  ▼
内网主机（frpc 容器）
  └─> Caddy :443        ← TLS 终结，仅监听容器内端口，不发布到宿主
        └─> gateway (APISIX) :9080
              ├─ 鉴权：JWT Bearer（API Key 模式已关闭）
              ├─ 限流：2 req/s、16 并发
              └─> map-align :8765 ──> etcd / redis
                                    └─> prometheus / grafana（内网）
```

> **公网端口为什么是 8443**：现场出口对 **443 端口上的 TLS** 存在策略性干扰（同一 IP 上明文 HTTP 可通、TLS 被 RST；改用 8443 后完全正常）。这是现场网络策略，不是服务端问题。换到无此干扰的网络时，把 `OBV_PUBLIC_PORT` 与 `OBV_FRP_REMOTE_PORT` 都改成 `443` 即可，无需改其它配置。

**为什么用隧道而不是端口映射**：现场出口是 5G，运营商 CGNAT（蜂窝侧 IP 是 `192.168.x` 私网），且内网还有多层 NAT。公网直连不可行，出站隧道是唯一不需要公网 IP、不需要端口映射的方案。

---

## 2. 交付物清单

| 路径 | 作用 | 是否需按环境修改 |
|---|---|---|
| `compose.yaml` | 平台主体编排（上游文件，**不要改**） | 否 |
| `compose.jwt.yaml` | 启用数字平台 JWT 的覆盖文件 | 否 |
| `compose.override.yaml` | **本部署的本地覆盖**：Grafana 端口/语言、JWT-only、Caddy、frpc、看门狗 | 否（全部走环境变量） |
| `.env` | 全部环境变量（由 `.env.example` 复制而来） | **是** |
| `local/caddy/Caddyfile` | TLS 终结与反向代理 | 否（域名走变量） |
| `local/frp/frpc.toml` | 内网隧道客户端 | 否（地址走变量） |
| `local/frp/frps.toml` | 公网服务器隧道服务端（复制到服务器） | token 需一致 |
| `local/watchdog-rust/` | 隧道断连 + 证书到期告警（Rust） | 否 |
| `gateway/apisix/sync.py` | OBV_JWT_ONLY=1 时仅发布 JWT 和健康路由 | 否 |
| `deploy/generate-secrets.ps1` | 一键生成密钥与 `.env` | — |
| `deploy/frps-linux.sh` / `frps-windows.ps1` | 公网服务器部署 frps | — |
| `deploy/verify.ps1` | 部署自检（11 项） | — |
| `secrets/` | 密钥与证书（**已被 .gitignore 忽略**） | **是** |

`secrets/` 需要的内容：

```
secrets/api-keys             # "obv-backend <64 hex>"（API Key 已停用，但 sync.py 仍校验格式）
secrets/digital-jwt-key      # HS256 共享密钥，必须与数字平台一致
secrets/grafana-password     # Grafana admin 密码
secrets/tls/fullchain.pem    # 证书链
secrets/tls/privkey.pem      # 私钥
```

### 2.1 镜像清单

> 三服务迁移与验收见 [部署入口](../deploy/README.md)。

**需拉取（上游）**

| 镜像 | 用途 | 何时启动 |
|---|---|---|
| `apache/apisix:3.14.1-debian` | 统一网关：路由、JWT 鉴权、限流、Prometheus 指标 | 默认 |
| `quay.io/coreos/etcd:v3.5.21` | 存路由与凭证 | 默认 |
| `redis:7.4-alpine` | 限流计数 | 默认 |
| `python:3.12-alpine` | `init` / `sync` 一次性任务 | 默认 |
| `caddy:2-alpine` | TLS 终结与反向代理 | 默认（override） |
| `fatedier/frpc:v0.61.1` | 内网隧道客户端 | 默认（override） |
| `prom/prometheus:v3.5.0` | 指标采集 | `--profile monitoring` |
| `grafana/grafana:12.3.1` | 看板 | `--profile monitoring` |
| `prom/node-exporter:v1.9.1` | 主机指标 | `--profile monitoring` |
| `gcr.io/cadvisor/cadvisor:v0.52.1` | 容器指标 | `--profile monitoring` |
| `prom/blackbox-exporter:v0.27.0` | 主动探测 | `--profile monitoring` |

**本地构建**

| 镜像 | 来源 | 说明 |
|---|---|---|
| `obv-map-align:platform` | `services/algorithms/map-align/Dockerfile` | Rust HTTP 层 + C++20 求解器（多阶段构建） |
| `obv-tunnel-watch:local` | `local/watchdog-rust/Dockerfile` | Rust 看门狗（断连告警 + 证书到期），约 129 MB |

**公网服务器**：只需 `fatedier/frps:v0.61.1`；无 Docker 时用二进制 + systemd / 计划任务。

**Docker Hub 限速时的替代方案**（拉取后打回原名，compose 配置无需改动）：

```powershell
docker pull docker.1panel.live/fatedier/frpc:v0.61.1
docker tag docker.1panel.live/fatedier/frpc:v0.61.1 fatedier/frpc:v0.61.1

docker pull docker.m.daocloud.io/grafana/grafana:12.3.1
docker tag docker.m.daocloud.io/grafana/grafana:12.3.1 grafana/grafana:12.3.1
```

> 主机上另有 `calciumion/new-api` 容器占用 `3000` 端口，**不属于本系统**，不要改动。

### 2.2 端口一览

**对外**

| 端口 | 服务 | 可见范围 | 配置项 |
|---|---|---|---|
| `8443/tcp` | 公网 HTTPS 入口（frps → frpc → Caddy） | 公网 | `OBV_PUBLIC_PORT` / `OBV_FRP_REMOTE_PORT` |
| `3001/tcp` | Grafana | 局域网 | `OBV_GRAFANA_PORT` |
| `8765/tcp` | APISIX 网关（局域网明文） | 局域网 | `OBV_PORT` |

**容器内部（不发布到宿主）**

| 端口 | 服务 | 网络 |
|---|---|---|
| `9080` | APISIX 业务端口（宿主 8765 → 此端口） | default |
| `8765` | map-align | algorithms（internal） |
| `2379/2380` | etcd | control（internal） |
| `6379` | redis | control（internal） |
| `9180` | APISIX Admin API（仅网关容器内 127.0.0.1） | — |
| `9091` | APISIX 指标 | metrics（internal） |
| `9090` / `9115` / `9100` / `8080` | prometheus / blackbox / node / cadvisor | metrics（internal） |
| `443` | Caddy TLS（frpc 转发目标，不发布到宿主） | default |
| `7001` | frp 控制端口（在公网服务器上） | — |

---

## 3. 前置条件

| 项 | 要求 |
|---|---|
| 内网主机 | Docker Desktop / Docker Engine + Docker Compose v2；能出网（出站 443 与 frp 端口） |
| 公网服务器 | 有公网 IP；放行 frp 控制端口与业务端口；Linux 或 Windows 均可 |
| 域名 | 一个可解析的域名，A 记录指向**公网服务器** |
| 证书 | 公网 CA 签发（腾讯云免费 DV 90 天即可），域名须与 `OBV_PUBLIC_DOMAIN` 一致 |

---

## 4. 从零部署

### 4.1 内网主机

```powershell
git clone <repo> ; cd obv-map-align

# 1) 生成密钥 + .env（域名与公网服务器 IP 按实际填）
pwsh deploy/generate-secrets.ps1 -Domain obv.example.com -FrpServer 203.0.113.10

# 安全读取 .env 的 OBV_FRP_TOKEN，公网服务器要用同一个

# 2) 放置证书（腾讯云控制台申请 DV 证书，下载 Nginx 格式后解压）
#    algo.example.com_bundle.crt -> secrets/tls/fullchain.pem
#    algo.example.com.key        -> secrets/tls/privkey.pem

# 3) 启动主体（含监控与看门狗）
docker compose --profile monitoring up -d --build
```

### 4.2 公网服务器

Linux：

```bash
sudo bash deploy/frps-linux.sh <TOKEN>
```

Windows（管理员 PowerShell）：

```powershell
powershell -ExecutionPolicy Bypass -File deploy/frps-windows.ps1 -Token <TOKEN>
```

脚本会：写 `frps` 配置（**控制端口默认 7001**，业务端口默认 **8443**）、放行系统防火墙、优先用 Docker 启动（默认镜像拉不动时自动切国内源），无 Docker 时退回二进制 + systemd（Linux）或计划任务（Windows）。

> **云厂商安全组仍需单独放行**：控制端口（如 7001/TCP）与业务端口（8443/TCP）。安全组不要整段放开。

### 4.3 DNS

把 `OBV_PUBLIC_DOMAIN` 的 A 记录指向公网服务器 IP。

### 4.4 自检

```powershell
pwsh deploy/verify.ps1
```

预期 11 项全部 `[PASS]`，覆盖：配置完整性、容器状态、隧道建立、内网入口、鉴权拒绝、DNS、公网 HTTPS、证书链、响应头、证书剩余有效期。

---

## 5. 换机器

### 5.1 只换公网服务器

1. 新服务器执行 `deploy/frps-linux.sh <同一个 TOKEN>`（**token 必须与内网 `.env` 一致**）
2. 云安全组放行控制端口与 **8443**
3. 改 DNS A 记录指向新服务器 IP
4. 内网改 `.env` 的 `OBV_FRP_SERVER` 为新 IP，然后：

```powershell
docker compose --profile monitoring up -d --force-recreate frpc
docker logs obv-algorithm-platform-frpc-1 --tail 5   # 应出现 start proxy success
```

**内网其它配置无需改动**，域名与证书都不受影响。

### 5.2 只换内网主机

1. 新主机装好 Docker，克隆仓库
2. 复制原主机的 `secrets/`（含证书）与 `.env`
3. `docker compose --profile monitoring up -d --build`

> frp 是**内网主动外连**，因此换内网主机**不需要动公网服务器和 DNS**。
> 注意 `.env` 里 `OBV_SOLVER_THREADS` 需按新主机核数调整（实测 16 线程为常见最优）。

### 5.3 只换域名

1. 申请新域名证书，替换 `secrets/tls/fullchain.pem` 与 `privkey.pem`
2. 改 `.env` 的 `OBV_PUBLIC_DOMAIN` 与 `OBV_WATCH_URL`
3. DNS 新域名指向公网服务器
4. `docker compose --profile monitoring up -d --force-recreate caddy tunnel-watch`

Caddyfile 通过 `{$OBV_PUBLIC_DOMAIN}` 读取域名，无需改文件。

---

## 6. 调用方式

鉴权**只接受 JWT Bearer**（API Key 模式已关闭，两种凭证同时携带会返回 401）。

> 下面的 URL 使用 `:8443`。若你的网络对 443 无干扰，可去掉端口（详见第 8 章）。

```powershell
$token = '<数字平台 Access Token>'

# JSON 方式（base64 内嵌）
curl.exe -H "Authorization: Bearer $token" -H "Content-Type: application/json" `
  --data-binary "@req.json" https://obv.example.com:8443/api/map-align/v1/align

# 文件上传方式（推荐，请求体小 25%）
curl.exe -H "Authorization: Bearer $token" `
  -F "reference_pgm=@ref.pgm" -F "reference_yaml=@ref.yaml" `
  -F "moving_pgm=@mov.pgm"    -F "moving_yaml=@mov.yaml" `
  -F "options=<opts.json" `
  https://obv.example.com:8443/api/map-align/v2/align
```

| 接口 | 路径 | 鉴权 |
|---|---|---|
| 健康检查 | `/health`、`/api/map-align/health` | 公开 |
| 放置 | `/api/map-align/v1/place`（兼容 `/v1/place`） | Bearer |
| JSON 配准 | `/api/map-align/v1/align`（兼容 `/v1/align`） | Bearer |
| 文件配准 | `/api/map-align/v2/align`（兼容 `/v2/align`） | Bearer |

限流：每用户 2 req/s、burst 4；并发 16。超限 429。

---

## 7. 运维

### 7.1 证书续期（90 天，务必处理）

看门狗在到期前 14 天开始告警。续期步骤：

1. 腾讯云 SSL 控制台申请新免费证书（DNS 验证）
2. 下载 Nginx 格式，解压出 `*_bundle.crt` 与 `*.key`
3. 覆盖 `secrets/tls/fullchain.pem`、`secrets/tls/privkey.pem`
4. `docker compose --profile monitoring up -d --force-recreate caddy`
5. 验证：`pwsh deploy/verify.ps1`

### 7.2 告警通道

`.env` 填 `OBV_ALERT_WEBHOOK`（钉钉/企业微信机器人地址）后重建看门狗即可收到：

```powershell
docker compose --profile monitoring up -d --force-recreate tunnel-watch
docker logs -f obv-algorithm-platform-tunnel-watch-1
```

看门狗检测：连续 3 次探测失败（隧道断/源站挂）、证书剩余 ≤14 天。

### 7.3 常用命令

```powershell
docker compose --profile monitoring ps -a          # 全部状态
docker compose --profile monitoring logs -f caddy  # 公网访问日志
docker compose logs -f frpc                        # 隧道状态
docker compose --profile monitoring logs -f sync   # 路由同步
pwsh deploy/verify.ps1                             # 一键自检
```

### 7.4 回滚

- 仅回滚业务镜像：改 `compose.override.yaml` 的 map-align 镜像 tag 后重建
- 完全停用公网入口：`docker compose --profile monitoring stop caddy frpc tunnel-watch`（内网 `8765` 仍可用）
- 关闭 JWT-only 恢复 API Key：删掉 `compose.override.yaml` 中 `sync` 的 command 覆盖，重建 `sync`

### 7.5 备份

需要备份的只有：`secrets/`（密钥与证书）、`.env`、以及公网服务器的 `frps.toml`。业务数据无状态（etcd 里是路由，可由 `sync` 重建）。

---

## 8. 排错手册（部署实录）

| 现象 | 原因 | 处理 |
|---|---|---|
| 改了 `compose.override.yaml` 不生效 | **一旦设置 `COMPOSE_FILE`，compose 不再自动加载 override** | `.env` 的 `COMPOSE_FILE` 必须列出全部三个文件 |
| 容器报 `PermissionError /run/secrets/...` | 对文件误用 `icacls (OI)(CI)` 会产生**空 ACL** | 先切断父目录继承，再对目录用 `(OI)(CI)`；子项靠继承 |
| Docker 报 `Access is denied` | secrets ACL 只留 Administrators，Docker Desktop 以非提权用户读文件 | 必须显式授予**当前用户账号**权限 |
| `400 Expected JSON options object` | PowerShell 吃掉 `-F "options={...}"` 里的引号 | 把 options 存文件，用 `-F "options=<opts.json"` |
| frpc 启动即退出，报找不到 `frpc.ini` | 官方镜像默认配置路径不是 TOML | compose 里显式 `command: ["-c", "/etc/frp/frpc.toml"]` |
| `Via: 1.1 Caddy` 去不掉 | Caddy 在代理写出后追加该头 | 必须在**站点级** `header { -Via }`，`header_down` 无效 |
| 镜像拉取卡住不动 | Docker Hub 限速 | 用 `docker.1panel.live/`、`docker.m.daocloud.io/` 镜像源拉取后 `docker tag` 回原名 |
| 业务接口 401 | 未带 Bearer，或同时带了 X-API-Key | 只带 `Authorization: Bearer` |
| 业务接口 404 | 路径或方法错误，或路由未同步 | 检查 sync 日志。无凭证应返回 401 |
| 429 | 触发限流（2 req/s） | 调用方加退避重试 |
| 从内网测公网域名很慢 | 请求要经本机上行绕到公网再回内网 | 外部调用方不受影响；内网验证可用 `--resolve` 指向本机 |
| 公网打不开 | 安全组未放行 / frps 未启动 / DNS 未生效 | 先看 `docker logs frpc` 是否 `start proxy success` |
| **公网 TLS 报 `Connection was reset`，但同一 IP 上明文 HTTP 正常**（对 443 发明文会拿到 Caddy 的 `HTTP/1.0 400 Bad Request`） | **出口网络对 443 上的 TLS 有策略性干扰**（DPI）。服务端完全正常：从服务器本机经隧道 TLS 访问返回 200；换成 8443 后从同一台客户端访问立即正常 | 把公网端口换掉：`.env` 的 `OBV_PUBLIC_PORT` 与 `OBV_FRP_REMOTE_PORT` 都改成 8443，frps 的 `allowPorts` 加入 8443，安全组放行 8443，重建 `frpc`/`tunnel-watch`（见 8.2） |
| frps 启动即退出，报 `cannot unmarshal string into Go value of type v1.ServerConfig` | **`frps.toml` 带 UTF-8 BOM**，frp 按 YAML 解析整份文件 | 用 `[IO.File]::WriteAllText($p, $text, (New-Object Text.UTF8Encoding($false)))` 重写，`Format-Hex` 确认首字节是 `62` 而不是 `EF BB BF` |
| frpc 报 `proxy [xxx] already exists` | 上次 frpc 异常退出后，frps 上残留会话未清理 | 等待心跳超时后重启 frpc；已通过心跳调优（10s/30s）把窗口缩短到约 30 秒 |

### 8.1 判断「端口被策略干扰」还是「服务端故障」

按顺序做三个测试，可快速定位（本环境实测结论：服务端正常，443 被干扰）：

| 测试位置 | 命令 | 判据 |
|---|---|---|
| 服务器本机经隧道 | `curl -k --resolve <域名>:<端口>:127.0.0.1 https://<域名>:<端口>/health` | 返回 200 → 服务端与隧道正常 |
| 同一 IP 发明文 | `curl http://<服务器IP>:<端口>/` | 若拿到 Caddy 的 `400 Bad Request` → 端口转发正常 |
| 换端口再试 | 在 frps `allowPorts` 和 `.env` 中把端口换成 8443 | TLS 恢复正常 → 原端口被策略干扰 |

三者组合即：明文通 + TLS 被 RST + 服务器本机 TLS 正常 ⇒ **出口网络对原端口的 TLS 干扰**，与服务端无关。

### 8.2 切换公网端口（例如 443 → 8443）

公网服务器：

```powershell
# 1) allowPorts 加入新端口（注意 UTF-8 无 BOM）
# 2) 重启 frps
schtasks /end /tn frps
Start-Sleep -Seconds 2
schtasks /run /tn frps
Start-Sleep -Seconds 3
Get-Content C:\frp\frps.log -Tail 12    # 应出现 tcp proxy listen port [8443]
```

云安全组放行新端口 TCP。

内网主机：

```powershell
# .env: OBV_FRP_REMOTE_PORT=8443 / OBV_PUBLIC_PORT=8443 / OBV_WATCH_URL 带端口
docker compose --profile monitoring up -d --force-recreate frpc tunnel-watch
docker logs obv-algorithm-platform-frpc-1 --tail 5    # start proxy success
pwsh deploy/verify.ps1
```

调用方 URL 相应带端口：`https://<域名>:8443/api/map-align/v1/align`。

### 8.3 frps 进程异常时的恢复

服务器（Windows）管理员 PowerShell：

```powershell
# 看端口归属（确认是 frps.exe 还是被别的进程占用）
Get-NetTCPConnection -LocalPort 8443,7001 -State Listen | Select-Object LocalAddress,LocalPort,OwningProcess
Get-Process -Id (Get-NetTCPConnection -LocalPort 8443 -State Listen).OwningProcess

# 重启 frps（计划任务方式）
schtasks /end /tn frps
schtasks /run /tn frps
Start-Sleep 3
Get-Content C:\frp\frps.log -Tail 15
```

Linux 内核方式同理：`systemctl restart frps`。

> frps 的日志务必指向文件（`log.to = "C:/frp/frps.log"`），计划任务方式下 console 输出会完全丢失，排障时无据可查。

---

## 9. 安全基线（必须满足）

| 项 | 要求 |
|---|---|
| 公网服务器 RDP | **不要对全网开放**，限定来源 IP；使用强密码 + 登录失败锁定 |
| 云安全组 | 只放行控制端口与 8443（或实际使用的公网端口）；**不要使用"全部 TCP 放行"** |
| 未知监听端口 | 公网服务器上非本部署的监听端口需确认用途或关闭 |
| `secrets/` 权限 | 仅管理员/属主可读（`deploy/generate-secrets.ps1` 自动处理） |
| TLS | 必须启用；frp 传输层 TLS 默认开启（`transport.tls.enable` 默认 true） |
| JWT 权限 | 如需最小权限，设置 `OBV_JWT_PERMISSION` 并要求数字平台在 Token 中携带 |
| 内网明文端口 | `8765` 为局域网 HTTP，Bearer 明文传输；确认内网可信后再保留 |

---

## 10. 已知限制

- 单机部署：etcd / redis / gateway / 算法均为单实例，无高可用
- frp 为单点：公网服务器或隧道中断时公网入口不可用（看门狗会告警）
- 证书自动续期未配置：当前为手动 90 天续期（如需自动化，可改用 DNS-01 + DNSPod API）
- 响应体大小与地图无关（叠加图约 110 KB），但请求体受 32 MiB 上限约束
- 内网出口上行带宽实测约 2 Mbps，仅影响从内网发起的测试，不影响外部调用方的上传