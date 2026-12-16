# AGENTS.md · 高精数字地图算法服务平台

本指引适用于仓库内的算法开发、平台集成和部署维护。新增算法先读第 1 节，再按第 9 节接入、第 10 节验收。

- [自动化接口文档中心](docs/api-docs.md) · 访问网关 `/docs`，凭证通过后可查看、调试和下载规范
- [开发框架、调度与异步 API](docs/algorithm-runtime.md) · [调度配置](services/runtime/scheduler.yaml) · [网关接入](docs/onboarding.md)
- [二维地图 OpenAPI](services/algorithms/map-align/docs/openapi.yaml) · [BIM 转点云](services/algorithms/obv-pcd/README.md) · [三维点云配准](services/algorithms/point-cloud-registration/README.md)
- [部署与运维](docs/DEPLOYMENT.md) · [监控](docs/monitoring.md) · [数字平台鉴权](docs/digital-jwt.md)

## 1. 算法开发框架

**算法内核用 C++20，HTTP 服务用 Rust（Axum + Tokio）。** 每个算法独立构建镜像。一个容器内由 Rust 服务管理本算法的 C++ Worker 池。各算法通过公共 Rust 库和独立的任务 Redis 协调资源。

| 要做的事 | 技术与代码位置 | 责任边界 |
|---|---|---|
| 实现算法 | C++20，算法目录下的 `solver/` 或 `src/` | 文件解码、几何计算、采样、配准、质量判定、并行计算和结果写出。保留可独立运行的 CLI |
| 提供 HTTP 接口 | Rust 1.88、Axum、Tokio，`http/src/` | 路由、上传、参数校验、限额、HTTP 错误、异步查询、结果下载和调用方隔离 |
| 自动生成接口文档 | Rust + utoipa、OpenAPI 3.1、Scalar | 每个服务从 Rust 定义生成规范，文档中心按网关清单聚合。修改接口时同步更新注解与示例 |
| 管理进程 | 各算法的 Rust 适配层 | 创建私有工作目录、启动和复用子进程、解析进度、处理超时、回收空闲进程。计算密集工作交给 C++ |
| 复用任务能力 | [algo-runtime](services/runtime/src/lib.rs) | 读取 YAML、申请资源、任务状态、通用异步响应、指标。跨算法的共同行为在此维护 |
| 调度资源 | [Redis Lua 脚本](services/runtime/src/admission.lua) | 原子检查运行数、线程、内存和队列容量。队列只存标识与调度元数据 |
| 对外接入 | Apache APISIX、Lua、etcd | 网关验证身份、路由、限流、审计。Rust 按网关写入的 `X-Consumer-Username` 隔离任务，算法端口只在内网开放 |
| 构建与运维 | Docker Compose、Prometheus、Grafana | 镜像打包、服务发现、容器限制、指标和仪表盘 |
| 辅助脚本 | Python、PowerShell | 网关清单同步、测试、压测、部署自检。新增算法的生产 HTTP 入口统一使用 Rust |

### 1.1 处理一次请求

```text
客户端 → APISIX → Rust HTTP → 公共调度库 ↔ redis-task
                      ↓ 获得运行额度
                 C++20 Worker → 阶段事件、结果文件
                      ↓
                 Rust 返回结果或提供按用户隔离的查询与下载
```

- Rust 接收请求，校验类型、大小、字段和路径。用服务端生成的任务目录传递大文件，禁止拼接用户输入执行 Shell。BIM 的 Viewing 资源读取目前由 C++ 的 libcurl 完成，上游由服务端配置。
- Worker 通过 stdin 接收任务，stdout 仅写约定的协议消息并及时刷新，诊断信息写 stderr。约定输入文件、输出文件、阶段、成功和失败响应。每个进程同一时刻只处理一个任务。
- 阶段来自实际计算事件。百分比是阶段刻度。即使提前返回位姿，也要等文件生成结束再释放资源。超时、断管和协议异常后丢弃故障进程，下一项任务使用健康进程。
- Rust 和 C++ 都应校验各自处理的输入。配准接口须写明坐标系、变换方向、单位、旋转顺序及复核判据。低置信度只返回候选结果，禁止把候选当作正式位姿。

### 1.2 自动生成接口文档（所有新算法必做）

1. **定义与代码一起维护。** 在 `http/src/openapi.rs` 使用 `#[derive(OpenApi)]` 注册操作。优先在真实 Axum handler 上使用 `#[utoipa::path]`，请求与响应类型使用 `#[derive(ToSchema)]`。自定义分发器需显式绑定每条路径。地图服务沿用原 OpenAPI YAML 的字段约束，不要复制第二套字段表。
2. **描述实际契约。** 每个操作提供唯一 operationId、中文摘要、方法、路径、鉴权、参数位置、必填性、类型、范围、单位和默认值。列出支持的 Content-Type、上传限制、响应示例、错误码及复核语义。文件使用 binary，multipart 的 JSON 文本字段写出示例。异步接口写清 Prefer、202、poll、进度、结果及过期行为。
3. **接入平台。** 算法容器只在内网提供 `GET /openapi.json`。用公共库补全网关路径、任务与错误响应。在 `gateway/apisix/services/<名称>.json` 设置 `"openapi": true`。保持路径与清单一致，公开规范只使用网关同源地址。自定义任务下载协议需单独声明。
4. **发布与验证。** 新服务需要同步 APISIX 并重启文档聚合服务读取新清单。既有服务变更后重新构建并部署相应服务。文档中心实时读取规范，无需维护合并 JSON。用 [契约检查](tests/verify_openapi.py) 核对路由、引用、鉴权和示例，在 Scalar 验证在线调用。禁止提交真实令牌、客户文件、内网地址或带凭证的调试截图。

#### 1.2.1 使用指南与验收（含统一任务 API）

1. 每个服务提供中文使用指南，在单服务和全部算法文档中展示，写清前置数据、调用步骤、结果判读、限制及异常处理。
2. 所有输入和输出字段含中文业务说明，覆盖嵌套对象、路径、查询、请求头和响应头。注明必填条件、单位、范围、默认值和状态语义。
3. 提供可直接运行的典型场景示例。JSON 用 Scalar 请求示例，文件上传提供可复现的合成样本。禁止内置真实令牌和客户数据。
4. 用 [示例一致性测试](tests/verify_guides.py) 对实际算法验证请求、输出及关键业务约束，检查说明覆盖和未登录拒绝。发布前运行，不能仅验证 JSON 能解析。
5. 算法或接口版本变化时同批更新 [中文指南](services/api-docs/src/guides)、示例和断言，指南标记须与服务 OpenAPI 版本一致。
6. 指南与接口定义共用 APISIX 鉴权和服务可见性过滤。只通过已授权的规范分发内容，不另设公开文件入口。

### 1.3 统一算法与任务接入

- 新业务入口使用 [Rust 统一 API](services/platform/unified-api)，按 [统一接口规范](docs/unified-api.md) 提交任务。已有算法的独立 API 保留兼容性。算法计算使用 C++20，HTTP、任务适配和身份隔离使用 Rust Axum，APISIX 负责外部认证。
- 在 gateway/apisix/services 的服务清单添加 algorithm.title、version、inputs、parameters，核对 digital_jwt 和 clients。统一入口启动时读取清单。注册后同时维护 input.rs 中的字段校验与转发、tasks.rs 中的状态与结果映射以及 openapi.rs 中的表单和示例。禁止从外部请求接受上游服务地址。
- 复用原服务异步队列和资源预算。内部取消接口必须校验任务归属并归还 Worker 槽位，禁止直接发布到网关。仅 ACCEPTED 允许自动应用位姿，任务执行成功与配准质量分开表达。令牌不得写入重试记录。
- 同步更新 utoipa、Scalar、接口文档和 [集成测试](tests/verify_unified.py)，验证身份隔离、队列、运行中取消、失败、重试、删除、结果下载与旧接口。修改注册清单后重启 platform-api、api-docs 并运行网关同步。当前任务状态在单实例内存中，重启前排空并取回结果。

### 1.4 当前部署

当前部署形态：**内网主机（全部服务） + 公网服务器（仅 frps 转发）**，用 frp 出站隧道把公网流量引到内网，
因为现场出口处于运营商 CGNAT 之后，无法做端口映射。

```
调用方
  │ https://<OBV_PUBLIC_DOMAIN>:<OBV_PUBLIC_PORT>     ← 本环境 8443
  ▼
公网服务器  frps  ── 加密隧道 :7001（token） ──┐
                                              ▼
内网主机  frpc → Caddy :443 → APISIX :9080 → 三个算法服务
                                  ├─ etcd / redis（路由、凭证、限流）
                                  └─ Prometheus / Grafana（内网监控）
```

---

## 2. 三分钟上手

```powershell
# 启动（含监控与看门狗）
docker compose --profile monitoring up -d --build

# 自检（11 项：配置、容器、隧道、内网入口、公网 HTTPS、证书、响应头）
pwsh deploy/verify.ps1

# 日志
docker compose --profile monitoring logs -f caddy     # 公网访问
docker compose logs -f frpc                          # 隧道
docker compose --profile monitoring logs -f sync     # 路由同步
```

从零部署 / 换机器：`pwsh deploy/generate-secrets.ps1 -Domain <域名> -FrpServer <IP>`，详见部署文档。

---

## 3. 目录结构（谁是谁的）

```
obv-algorithm-platform/
├── compose.yaml              平台公共编排（网关、调度、算法、监控）
├── compose.jwt.yaml          上游：启用数字平台 JWT 的覆盖文件
├── compose.override.yaml     ★ 本部署的本地差异（端口、JWT-only、Caddy、frpc、看门狗）
├── .env.example              ★ 全部环境变量的唯一模板（复制成 .env）
├── gateway/apisix/
│   ├── config.yaml           上游：APISIX 配置（etcd 前缀 /obv/apisix、admin 仅本机）
│   ├── services/*.json       上游：服务注册清单（路由、限流、健康检查）
│   ├── sync.py               将服务清单和认证策略同步进 etcd
│   └── obv_jwt.lua           数字平台 JWT 校验及用户身份注入
├── services/
│   ├── platform/unified-api/ Rust 统一入口、算法注册和任务中心
│   ├── api-docs/             Rust 文档聚合服务与本地 Scalar 前端
│   ├── runtime/              Rust 公共库、scheduler.yaml、准入脚本及测试
│   └── algorithms/
│       ├── map-align/        二维地图放置与配准，CMake + C++20
│       ├── obv-pcd/          BIM 转 PCD，C++20 代码在 src/
│       └── point-cloud-registration/  三维配准，C++20 代码在 solver/
├── monitoring/               上游：Prometheus、Grafana 仪表盘与 provisioning
├── local/                    ★ 本部署补丁（全部由 compose.override.yaml 挂载）
│   ├── caddy/Caddyfile       反向代理 + TLS（域名走 {$OBV_PUBLIC_DOMAIN}）
│   ├── frp/frpc.toml         内网隧道客户端
│   ├── frp/frps.toml         公网服务器隧道服务端（复制到服务器）
│   └── watchdog-rust/        隧道断连 + 证书到期告警（Rust，无第三方 HTTP 框架）
├── deploy/                   ★ 部署脚本：generate-secrets / frps-* / verify
├── docs/                     平台与部署文档
├── secrets/                  密钥与证书（**gitignore，绝不提交**）
└── tests/                    上游：接口一致性验证
```

**改动的分界线**：上游文件（`compose.yaml`、`gateway/`、`services/`、`monitoring/`）尽量不动；
本地差异一律写进 `compose.override.yaml` + `local/`，这样上游更新时不会冲突。

---

## 4. 镜像清单

**需拉取（上游）**

| 镜像 | 用途 | 启动条件 |
|---|---|---|
| `apache/apisix:3.14.1-debian` | 统一网关：路由、JWT、限流、指标 | 默认 |
| `quay.io/coreos/etcd:v3.5.21` | 存路由与凭证 | 默认 |
| `redis:7.4-alpine` | 两个实例，`redis` 负责网关限流，`redis-task` 负责调度 | 默认 |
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
| `obv-platform-api:platform` | `services/platform/unified-api/Dockerfile` | Rust 统一算法与任务 API |
| `obv-api-docs:platform` | `services/api-docs/Dockerfile` | Rust 聚合服务与固定版本 Scalar 静态资源 |
| `obv-map-align:platform` | `services/algorithms/map-align/Dockerfile` | Rust 适配层 + C++ 求解器（多阶段） |
| `obv-pcd:platform` | `services/algorithms/obv-pcd/Dockerfile` | Rust HTTP + C++20 转换器 |
| `obv-registration:platform` | `services/algorithms/point-cloud-registration/Dockerfile` | Rust HTTP + C++20 配准器 |
| `obv-tunnel-watch:local` | `local/watchdog-rust/Dockerfile` | Rust 看门狗，约 129 MB |

**公网服务器**：只需 `fatedier/frps:v0.61.1`（或在无 Docker 时用二进制 + systemd/计划任务）。

> Docker Hub 在本环境经常限速。拉不动时用国内镜像源再打回原名：
> `docker pull docker.1panel.live/fatedier/frpc:v0.61.1 && docker tag docker.1panel.live/fatedier/frpc:v0.61.1 fatedier/frpc:v0.61.1`

**与本平台无关**：主机上另有 `calciumion/new-api` 容器占用 `3000` 端口，不属于本系统，不要改动。

---

## 5. 端口

**对外（宿主/公网）**

| 端口 | 服务 | 可见范围 |
|---|---|---|
| `8443/tcp` | 公网 HTTPS 入口（frps → frpc → Caddy） | 公网 |
| `3001/tcp` | Grafana（`OBV_GRAFANA_PORT`） | 局域网 |
| `8765/tcp` | APISIX 网关（局域网明文，`OBV_PORT`） | 局域网 |

> 443 未使用：现场出口对 443 上的 TLS 有策略性干扰，切换到 8443 后正常。详见部署文档第 8 章。

**容器内部（不发布）**

| 端口 | 服务 |
|---|---|
| `9080` | APISIX 业务端口（宿主 8765 映射到此） |
| `8765` | map-align（算法容器） |
| `8080` | platform-api、api-docs、obv-pcd 和 point-cloud-registration 各自在独立容器监听 |
| `2379/2380` | etcd（`control` 网络） |
| `6379` | redis（`control` 网络）及 redis-task（`tasks` 网络） |
| `9180` | APISIX Admin API（仅网关容器内 127.0.0.1） |
| `9091` | APISIX 指标（`metrics` 网络） |
| `9090` / `9115` / `9100` / `8080` | prometheus / blackbox / node / cadvisor |
| `443` | Caddy 容器内 TLS（frpc 转发目标，不发布到宿主） |
| `7001` | frp 控制端口（公网服务器） |

---

## 6. 接口

| 方法 | 路径 | 鉴权 |
|---|---|---|
| `GET` | `/docs`、`/docs/{算法名}` | 登录入口，未认证不展示接口定义 |
| `GET` | `/openapi.json`、`/api/{算法名}/openapi.json` | 与网关认证策略一致 |
| `GET` | `/health`、`/api/map-align/health` | 公开 |
| `POST` | `/api/map-align/v1/place`（兼容 `/v1/place`） | Bearer |
| `POST` | `/api/map-align/v1/align`（兼容 `/v1/align`） | Bearer，JSON + base64 |
| `POST` | `/api/map-align/v2/align`（兼容 `/v2/align`） | Bearer，multipart 文件上传 |
| `GET` | `/api/obv-pcd/health`、`/api/point-cloud-registration/health` | 公开 |
| `POST` | `/api/obv-pcd/v1/convert` | Bearer，Viewing JSON、ZIP 或 multipart |
| `POST` | `/api/point-cloud-registration/v1/align` | Bearer，multipart |
| `GET` | `/api/{算法名}/v1/jobs/{id}` | 提交者身份 |
| `GET` | `/api/{算法名}/v1/jobs/{id}/result` | 地图与 BIM，提交者身份 |
| `GET` | `/api/point-cloud-registration/v1/jobs/{id}/files/{name}` | 点云文件，提交者身份 |

- 本部署使用 `compose.jwt.yaml` 开启数字平台 JWT，`compose.override.yaml` 设置 `OBV_JWT_ONLY=1`。`sync.py` 只注册 JWT 业务路由。调用时只传 `Authorization: Bearer <token>`，不要同时发送 API Key。
- 默认同步。原 POST 加 `Prefer: respond-async` 可返回 HTTP 202，按响应的 `poll` 轮询。点云还兼容 `options.async=true`。等待时点云保留 `status=running`，看 `stage=queued` 判断排队。
- HTTP 成功与配准质量分别判断。`accepted` 表示可采用，`needs_review` 需人工复核，`no_match` 未匹配。异步地图任务的 `completed` 表示执行完成，仍需读取结果中的业务状态。
- 网关速率、并发及超时分别见 [服务清单](gateway/apisix/services)。网关和调度层都可能返回 429，客户端应退避。上传限制为 32 MiB。

调用示例：

```powershell
curl.exe -H "Authorization: Bearer $token" `
  -F "reference_pgm=@ref.pgm" -F "reference_yaml=@ref.yaml" `
  -F "moving_pgm=@mov.pgm"    -F "moving_yaml=@mov.yaml" `
  -F "options=<$env:TEMP\opts.json" `
  https://<域名>:8443/api/map-align/v2/align
```

---

## 7. 配置入口

调度参数见 [scheduler.yaml](services/runtime/scheduler.yaml)。下表列出未被环境变量覆盖时的默认值。

| 算法 | Worker 最小–最大 | 每进程线程 | 每任务内存预算 | 空闲回收 | 额外排队槽 |
|---|---:|---:|---:|---:|---:|
| map-align | 1–2 | 8 | 768 MiB | 300 秒 | 8 |
| point-cloud-registration | 0–2 | 8 | 1400 MiB | 180 秒 | 8 |
| obv-pcd | 0–1 | 1 | 1152 MiB | 120 秒 | 4 |

- 默认全局预算为 24 线程、6144 MiB，最多运行 6 项、等待 24 项。同步和异步等待时限分别为 10 秒、120 秒。调度允许能使用剩余资源的任务先执行。
- `ALGO_CONFIG_PATH` 选择宿主机 YAML，所有算法使用同一份配置。非空的 `OBV_WORKERS`、`OBV_SOLVER_THREADS`、`PCD_WORKERS`、`PCD_THREADS` 优先。更改前排空任务并下载结果，更改后重建受影响的容器。
- 内存预算按声明值核算，另为缓存、上传缓冲区和临时文件留足空间。`redis-task` 的 AOF 仅持久化调度数据。任务状态和文件留在单实例本地，重启后无法续跑。扩展容器副本前先解决任务归属和结果共享。

全部环境变量见 [.env.example](.env.example)。关键项：

| 变量 | 作用 | 本环境值 |
|---|---|---|
| `COMPOSE_FILE` | **必须显式列出三个文件**（见坑 1） | `compose.yaml;compose.jwt.yaml;compose.override.yaml` |
| `OBV_PUBLIC_DOMAIN` / `OBV_PUBLIC_PORT` | 对外域名与端口（Caddy 站点、看门狗 URL 都依赖） | `algo.4digitalcenter.cloud` / `8443` |
| `OBV_FRP_SERVER` / `OBV_FRP_PORT` / `OBV_FRP_TOKEN` | 隧道目标与控制端口、认证 token | `111.230.23.159` / `7001` / 见 `.env` |
| `OBV_FRP_REMOTE_PORT` | 公网映射端口（= `OBV_PUBLIC_PORT`） | `8443` |
| `OBV_SOLVER_THREADS` | 求解线程数 | `16`（本部署覆盖值） |
| `OBV_BIND` / `OBV_PORT` | 网关局域网绑定与端口 | `0.0.0.0` / `8765` |
| `OBV_GRAFANA_PORT` / `OBV_GRAFANA_BIND` / `OBV_GRAFANA_LANG` | Grafana | `3001` / `0.0.0.0` / `zh-Hans` |
| `OBV_WATCH_*` / `OBV_ALERT_WEBHOOK` | 看门狗间隔、阈值、证书预警天数、告警 webhook | `60` / `3` / `14` / 空 |
| `OBV_JWT_SUBJECT` / `OBV_JWT_PERMISSION` | JWT 用户标识声明名、权限校验值 | 空（仅验证登录身份） |

密钥（`secrets/`，gitignore）：`api-keys`、`digital-jwt-key`、`grafana-password`、`tls/{fullchain,privkey}.pem`。

---

## 8. 必须避开的坑（全部踩过）

| # | 坑 | 现象 | 正确做法 |
|---|---|---|---|
| 1 | **`COMPOSE_FILE` 一旦设置，`compose.override.yaml` 不再自动加载** | 改了 override 却不生效，Grafana 端口/JWT-only 全部失效 | `.env` 里三个文件全部列出 |
| 2 | **`frps.toml` 带 UTF-8 BOM** | frps 启动即退出：`cannot unmarshal string into Go value of type v1.ServerConfig` | 用 `[IO.File]::WriteAllText(..., UTF8Encoding($false))`；`Format-Hex` 确认首字节 `62` |
| 3 | **`icacls` 对文件误用 `(OI)(CI)`** | 产生**空 ACL**，容器报 `PermissionError /run/secrets/...`，Docker 报 `Access is denied` | 先切断父目录继承，再对目录用 `(OI)(CI)`，子项靠继承；必须显式授予当前用户账号 |
| 4 | **PowerShell 吞掉 `curl -F "options={...}"` 的引号** | `400 Expected JSON options object` | 把 JSON 存文件，用 `-F "options=<opts.json"` |
| 5 | **frpc 镜像默认找 `./frpc.ini`** | 容器反复退出，日志 `open ./frpc.ini: no such file` | compose 里显式 `command: ["-c", "/etc/frp/frpc.toml"]` |
| 6 | **Caddy 的 `Via` 头** | 响应头泄露代理 | 必须站点级 `header { -Via }`；`header_down -Via` 无效 |
| 7 | **API Key 与 Bearer 同时携带** | 401 | 只带 `Authorization: Bearer` |
| 8 | **frp 两端 `tcpMux` 不一致** | 登录即 `connect to server error: EOF` | 该配置必须两端一致，不要单边关闭 |
| 9 | **frpc 异常重启后 frps 残留会话** | `proxy [xxx] already exists`，443/8443 假成功 | 等心跳超时（已调至 ~30 s）再重启 frpc |
| 10 | **443 端口 TLS 被出口策略干扰** | 明文通、TLS 被 RST，Caddy 无日志 | 换 8443（见部署文档 8.1/8.2） |

---

## 9. 修改规范

### 9.1 新算法接入步骤

1. **确定接口契约。** 在 `services/algorithms/<名称>/` 建立 `solver/`、`http/`、`tests/`、`Dockerfile` 和 `README.md`。记录输入格式、大小限制、输出、错误码和示例。保留已有路径、字段、单位、响应头及鉴权行为。
2. **实现 C++20 内核。** 让 CLI 和循环 Worker 调用同一个计算入口，先用固定样本验证 CLI。约束 OpenMP、OpenCV 等库的并行度，避免每个 Worker 各自用满整机。
3. **接入 Rust。** 在 `http/Cargo.toml` 引用 `algo-runtime = { path = "../../../runtime" }`。普通单结果接口参考 [BIM 服务](services/algorithms/obv-pcd/http/src/main.rs)，使用 `init`、`cleanup`、`submit`、`Progress::set`、`lookup`。多文件或提前返回参考 [点云服务](services/algorithms/point-cloud-registration/http/src/main.rs)，复用 `reserve`、`schedule`、`finish`。
4. **声明资源。** 在 YAML 新增算法条目，同时检查公共库中名称、线程与 Worker 上限映射。实现最小预热、按需创建、超时退出、空闲回收，确保失败与取消路径也释放资源。
5. **注册与打包。** 按平台开发任务更新公共 Compose。构建上下文用 `./services`，Dockerfile 路径用 `algorithms/<名称>/Dockerfile`，复用 `*runtime` 与 `*runtime-env`。在 `gateway/apisix/services/` 声明路径、方法、限流及 `digital_jwt`。通用异步接口设 `async_jobs: true`，多文件接口显式列出路由。
6. **接入自动文档。** 按第 1.2 节实现并验证，新增接口须与实现同批提交文档定义。
7. **接入监控。** 提供 `/health` 和内部 `/metrics`，复用 `algo_runtime::metrics()`。配置 Prometheus 抓取和网关健康探测，核对 Grafana 的 [任务仪表盘](monitoring/grafana/dashboards/tasks.json)。指标标签避免用户、文件名与任务 ID。

### 9.2 仓库与部署边界

1. 本地部署维护时不修改上游文件。仅在明确要求更新平台本身时，按任务范围修改公共源码和编排。仅此部署需要的差异保留在 `compose.override.yaml` 或 `local/`，避免上游更新时冲突。
2. 修改共享运行库、准入脚本或网关同步逻辑时，检查三个现有算法的兼容性。
3. **不要提交** `secrets/`、`.env`（已在 `.gitignore`）。
4. **不要在代码里硬编码域名/IP/端口**：一律走 `.env`；Caddyfile 用 `{$OBV_PUBLIC_DOMAIN}`，frpc 用 `{{ .Envs.X }}`。
5. **不要为了"单包交付"把网关/etcd/redis/算法合并成一个镜像**：运行时异构、伸缩轴不同、故障隔离和安全边界都会被破坏（详见 README 讨论）。
6. 文档里的命令必须在当前环境**实际跑过**再写进去。

---

## 10. 验证与安全底线

**按改动范围验收**

| 变更 | 至少验证 |
|---|---|
| C++20 算法 | 固定样本、异常输入、低重叠样本。比较精度、复核判定、结果文件及耗时 |
| Rust 接口 | 同步与异步结果一致、进度、文件下载、未鉴权拒绝、跨用户 404、超时后可再次执行 |
| 接口定义 | 运行 `tests/test_sync.py` 和 `tests/verify_openapi.py`，检查 Scalar 登录、按服务切换、JSON 下载和同源调试 |
| 共享调度 | [准入测试](services/runtime/tests/admission.py)、[跨算法预算](services/runtime/tests/shared_budget.py)、[任务接口](services/runtime/tests/jobs.py)。确认队满拒绝、超额排队、资源释放及空闲回收 |
| 性能 | 固定输入和并发配置，区分冷启动与缓存命中，记录样本量、吞吐、均值、P95、容器内存峰值及质量差异 |
| 网关与部署 | 核对合并后的 Compose、服务清单、JWT、健康检查、Prometheus 抓取和 Grafana 面板 |
| 仅文档 | 检查路径、链接、参数默认值和描述与实现一致 |

改完必须运行以下自检，记录未通过项。开发机隔离测试与生产验收分开报告。

```powershell
pwsh deploy/verify.ps1          # 11 项自检
```

**安全底线**：

- 公网服务器：RDP 不要全网开放；强密码 + 登录失败锁定；安全组只放行控制端口与公网 HTTPS 端口，**不要"全部 TCP 放行"**。
- `secrets/` 仅管理员/属主可读（`generate-secrets.ps1` 自动处理）。
- 证书 90 天到期（看门狗提前 14 天告警），续期后重建 `caddy`。
- 数字平台 `digital-jwt-key` 必须与平台侧一致；HS256 对称密钥一旦泄露即可伪造任意身份。
- 内网 `8765` 为明文 HTTP，Bearer 在其中裸传，仅在可信内网保留。
