# AGENTS.md · HDM算法平台

本指引适用于仓库内的算法开发、平台集成和部署维护。新增算法先读第 1 节，再按第 9 节接入、第 10 节验收。

- [架构图与实现状态](README.md#系统架构) · [平台目标架构、RustFS 接入与交付顺序](#11-平台目标架构与交付顺序)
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
- 同步更新 utoipa、Scalar、接口文档和 [集成测试](tests/verify_unified.py)，验证身份隔离、队列、运行中取消、失败、重试、删除、结果下载与旧接口。修改注册清单后重启 platform-api、api-docs 并运行网关同步。原 V1 任务状态在单实例内存中，重启前排空并取回结果。

### 1.3.1 点云偏差分析 V1

- [三维偏差引擎](services/algorithms/point-cloud-deviation/README.md) 使用现有统一文件中心。输入必须已配准且同一局部米制坐标系。无边界不得自行猜测建筑范围，边界带和外部点要独立保留。距离为无符号最近采样距离，不能将异常簇自动标注为爆模。
- 启用 [compose.files.yaml](compose.files.yaml) 时以 [统一路由](gateway/apisix/point-cloud-deviation.json) 和 [扩展清单](gateway/apisix/services/extensions/point-cloud-deviation.json) 发布。hdm-catalog、hdm-docs 使用同版本平台和文档镜像加载扩展清单，保留原任务实例。变更清单后更新只读副本，验收后专项同步。不要重启有内存任务的原 API。
- 统一 POST /api/v1/tasks 通过 X-HDM-Algorithm: point-cloud-deviation 分流，后续只匹配 dev- 前缀。也可直接使用算法专属提交路径。禁止将通用任务请求无条件转发到偏差引擎。当前任务列表按实例保存，重启不恢复。输出持久化后保存报告 ID。
- 验收须执行 [偏差分析测试](tests/verify_deviation.py)，用 HDM_DEVIATION=1 验证聚合规范和中文指南。核对 Redis 预算、CPU、私有临时目录、故障进程回收、跨用户拒绝、取消和重试。不得在正式项目内清理测试文件。

### 偏差分析 2.0.0 部署与判读

- 保留 V1 入口和默认版本。仅持久任务 `POST /api/v2/tasks` 显式指定 2.0.0 才分发至 hdm-inspection。保持 V1 与 V2 的任务实例和网络别名分离。同步维护[协议说明](services/platform/hdm-data/src/tasks/inspection.md)、任务参数白名单、Rust 校验和 [C++ 检测](services/algorithms/point-cloud-deviation/solver/inspection.hpp)。
- 先校验坐标、单位、配准及面法向。距离沿法线为正，参考点云只验证设计面局部支撑。不得以未关联点填充零偏差，不得把整体位移直接标记为爆模。无测量能力时保留 null。投影面积、积分体积和基于阈值的缺陷候选均需复核，不自动生成整改指令。
- 使用[确定性内核样本](services/algorithms/point-cloud-deviation/tests/inspection.py)和[HTTPS 验收](tests/verify_inspection.py)覆盖正负号、合格率、面关联、未关联、重复面歧义、退化拟合、误判防护、清单权限、V1 兼容。现场复核另记录设备噪声、采样密度、BIM 版本和控制点误差。
- V1 内存入口 point-cloud-deviation 保持独立。持久任务的偏差 1.0.0 由 hdm-task-deviation 处理，2.0.0 由 hdm-inspection 处理。两者使用不同网络别名，共用 Redis 准入预算。
- 滚动更新时先验证 hdm-task-bridge，以 tasks-bridge 专项同步切至临时入口。默认桥接期间新检测请求暂返 503。只有新旧执行器都支持 2.0.0 时才可在临时实例设置 `HDM_BRIDGE_INSPECTION=1`。排空旧任务，停止旧执行器后再启用新执行器。文件服务同步变更时先用独立临时文件入口承接流量。核对正式实例健康、APISIX 上游和 HTTPS 后再撤临时实例。迁移后的回退需先检查表结构与文件状态兼容性。

### 1.4 当前部署

当前部署形态：**内网主机（全部服务） + 公网服务器（仅 frps 转发）**，用 frp 出站隧道把公网流量引到内网，
因为现场出口处于运营商 CGNAT 之后，无法做端口映射。

```
调用方
  │ https://<OBV_PUBLIC_DOMAIN>:<OBV_PUBLIC_PORT>     ← 本环境 8443
  ▼
公网服务器  frps  ── 加密隧道 :7001（token） ──┐
                                              ▼
内网主机  frpc → Caddy :443 → APISIX :9080 → 统一 API、文档中心与算法服务
          内网客户端 → Caddy LAN :8443 → APISIX 或 /grafana/
                                  ├─ etcd / redis（路由、凭证、限流）
                                  └─ Prometheus / Grafana（内网监控）
```

---

## 2. 三分钟上手

```powershell
# 启动（含监控与看门狗）
docker compose --profile monitoring up -d --build

# 自检（含内网 HTTPS、Grafana 公网隔离和端口发布检查）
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
hdm-algorithm-platform/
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
│       ├── workface-split/   工作面划分
│       ├── workorder-dispatch/ 工单调度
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
| `obv-workface-split:platform` | `services/algorithms/workface-split/Dockerfile` | 工作面划分 |
| `obv-workorder-dispatch:platform` | `services/algorithms/workorder-dispatch/Dockerfile` | 工单调度 |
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
| `8443/tcp` | 内网 HTTPS 入口（Caddy LAN），含 `/grafana/` | 局域网直连 |

> 443 未使用：现场出口对 443 上的 TLS 有策略性干扰，切换到 8443 后正常。详见部署文档第 8 章。

**容器内部（不发布）**

| 端口 | 服务 |
|---|---|
| `9080` | APISIX 业务端口，仅由反向代理和内部服务访问 |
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
| point-cloud-deviation | 0–1 | 1 | 1536 MiB | 120 秒 | 3 |
| point-cloud-registration | 0–2 | 8 | 1400 MiB | 180 秒 | 8 |
| obv-pcd | 0–1 | 1 | 1152 MiB | 120 秒 | 4 |
| workface-split | 0–2 | 1 | 384 MiB | 120 秒 | 4 |
| workorder-dispatch | 0–2 | 1 | 384 MiB | 120 秒 | 4 |

- 默认全局预算为 24 线程、6144 MiB，最多运行 6 项、等待 24 项。同步和异步等待时限分别为 10 秒、120 秒。调度允许能使用剩余资源的任务先执行。
- `ALGO_CONFIG_PATH` 选择宿主机 YAML，所有算法使用同一份配置。非空的 `OBV_WORKERS`、`OBV_SOLVER_THREADS`、`PCD_WORKERS`、`PCD_THREADS` 优先。更改前排空任务并下载结果，更改后重建受影响的容器。
- 内存预算按声明值核算，另为缓存、上传缓冲区和临时文件留足空间。`redis-task` 的 AOF 仅持久化调度数据。V1 上游任务状态和临时文件留在单实例本地，重启后无法续跑。扩展容器副本前先解决任务归属和结果共享。

全部环境变量见 [.env.example](.env.example)。关键项：

| 变量 | 作用 | 本环境值 |
|---|---|---|
| `COMPOSE_FILE` | 三个基础文件后按需追加数据网络和文件服务 | `compose.yaml;compose.jwt.yaml;compose.override.yaml;compose.hdm.yaml;compose.files.yaml` |
| `OBV_PUBLIC_DOMAIN` / `OBV_PUBLIC_PORT` | 对外域名与端口（Caddy 站点、看门狗 URL 都依赖） | `algo.4digitalcenter.cloud` / `8443` |
| `OBV_FRP_SERVER` / `OBV_FRP_PORT` / `OBV_FRP_TOKEN` | 隧道目标与控制端口、认证 token | `111.230.23.159` / `7001` / 见 `.env` |
| `OBV_FRP_REMOTE_PORT` | 公网映射端口（= `OBV_PUBLIC_PORT`） | `8443` |
| `OBV_SOLVER_THREADS` | 求解线程数 | `16`（本部署覆盖值） |
| `OBV_HTTPS_BIND` | 内网 Caddy 监听地址 | 部署时指定宿主机局域网地址 |
| `OBV_GRAFANA_LANG` | Grafana 语言 | `zh-Hans` |
| `OBV_WATCH_*` / `OBV_ALERT_WEBHOOK` | 看门狗间隔、阈值、证书预警天数、告警 webhook | `60` / `3` / `14` / 空 |
| `OBV_JWT_SUBJECT` / `OBV_JWT_PERMISSION` | JWT 用户标识声明名、权限校验值 | 空（仅验证登录身份） |

密钥（`secrets/`，gitignore）：`api-keys`、`digital-jwt-key`、`grafana-password`、`tls/{fullchain,privkey}.pem`。

---

## 8. 必须避开的坑（全部踩过）

| # | 坑 | 现象 | 正确做法 |
|---|---|---|---|
| 1 | **`COMPOSE_FILE` 一旦设置，`compose.override.yaml` 不再自动加载** | 改了 override 却不生效，Grafana 端口/JWT-only 全部失效 | `.env` 列出所有启用的编排文件 |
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
2. 修改共享运行库、准入脚本或网关同步逻辑时，检查全部注册算法的兼容性。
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
pwsh deploy/verify.ps1          # 部署自检
```

**安全底线**：

- 公网服务器：RDP 不要全网开放；强密码 + 登录失败锁定；安全组只放行控制端口与公网 HTTPS 端口，**不要"全部 TCP 放行"**。
- `secrets/` 仅管理员/属主可读（`generate-secrets.ps1` 自动处理）。
- 证书 90 天到期（看门狗提前 14 天告警），续期后重建 `caddy`。
- 数字平台 `digital-jwt-key` 必须与平台侧一致；HS256 对称密钥一旦泄露即可伪造任意身份。
- 生产组合配置只发布 HTTPS。禁止恢复宿主机 8765、3001 的 HTTP 映射。Grafana 仅内网直连可用，公网同路径必须返回 404。

## 11. 平台目标架构与交付顺序

### 空间引擎 1.0.0

- [点云空间处理](services/algorithms/point-cloud-spatial/README.md)只在 V2 任务白名单注册。不要在 V1 清单伪造独立 HTTP 服务。接口变更同步维护 [参数说明](services/platform/hdm-data/src/tasks/spatial.md)、示例、[内核测试](services/algorithms/point-cloud-spatial/tests/kernel.py)和 [HTTPS 回归](tests/verify_spatial.py)。
- [共享空间库](services/spatial-core)使用 C++20 和 SQLite3。0 级用于精确裁剪。预览层每体素取一个原始点，先采样后裁剪，禁止将预览采样间距当作测量精度。
- hdm-tasks 和 hdm-spatial 使用同一版镜像，按算法分开认领 PostgreSQL 任务。空间执行器由独立的容器资源限制和单并发控制，不占原六算法 Worker 槽。只允许单实例独占 spatial-cache 卷。禁止从外部传入路径、缓存键、上游地址或存储凭据。
- 2026-12-20 已部署 hdm-spatial-tasks 1.0.1。首次引入空间任务时，先用桥接入口排空旧任务，确认旧执行器已退出才开放空间提交。后续仅当两侧都能认领和处理空间任务时才允许桥接实例设置 `HDM_SPATIAL_ROLE=api`。回退前排空空间任务，避免旧版本误领。
- 1,000 万点合成网格已验证原始层 ROI、LOD1/3、缓存复用和成果回读。原六算法的传输和点数限制保持不变。下一步验证真实扫描数据、稀疏场景、冷/热 P95、亿级规模和下游配准。

### 持久任务与数据集 V2

- 新项目优先使用[持久任务 API](docs/tasks-v2.md)。六个原有算法和空间引擎均支持文件 ID 和数据集版本。保留 V1 和旧调用约定，切勿为上线 V2 重启承载内存任务的实例。
- [任务实现](services/platform/hdm-data/src/tasks/mod.rs) 与[执行器](services/platform/hdm-data/src/tasks/worker.rs)使用 PostgreSQL 事务队列、租约及尝试记录。仅当前租约允许发布。变更算法同步维护槽名、版本、参数白名单、成果下载白名单、OpenAPI 与[合成验收](tests/verify_tasks_v2.py)。禁止外部指定上游地址、落库凭据或把候选位姿当成正式结果。
- 使用[独立清单](gateway/apisix/tasks-v2.json)和[增量迁移](services/platform/hdm-data/migrations/0003_tasks.sql)。不得回写已执行迁移。数据集版本固定引用单文件，不承诺原文件删除后仍可读取。删除空项目会清除任务与版本记录。故障切换、旧租约拒写和恢复需隔离演练，禁止拿线上业务做故障注入。

目标是让同一份 BIM 和实测数据在地图构建、机器人定位、施工偏差检测、工作面划分与工单调度之间按版本复用。每份成果都能追溯到项目、坐标系、输入版本、算法镜像、参数和质量结论。

**现状与边界**　含文件服务叠加层时有六个独立算法和一项 V2 空间任务，统一 API、公共运行库和 Redis 调度继续使用。统一文件中心已接入 PostgreSQL 和 RustFS，支持项目成员授权、文件 ID、分片与断点续传。V2 任务已持久化，千万点合成数据已验收，亿级点云尚未验收。实际接口以注册清单、OpenAPI 和验收结果为准。

### 架构图与实现状态

[README 架构图](README.md#系统架构) 直接引用[仓库内的 SVG](docs/images/platform-architecture.svg)。新增、下线或升级模块时，同批更新图中节点、本节和 README 摘要。按服务清单、实现、Compose 配置和验收结果判断状态。图中颜色表示功能覆盖程度，生产部署与性能指标另列验收证据。

| 图例 | 当前范围 |
|---|---|
| 绿色实线 · 已实现 | HTTPS 网关、统一 API 和文档、统一文件中心、六个已注册算法、V2 点云分块与裁剪、本地索引缓存、Redis 准入与限流、Prometheus 和 Grafana |
| 蓝色粗框 · 部分实现 | 任务恢复已通过隔离测试和六算法内网回归，尚无内核检查点。共享空间库已支持流式 PCD、三维分块、LOD 和 ROI，BIM 语义和多节点缓存仍待完善。数据集已支持单文件版本，算法清单尚缺版本追溯，调度和进程池尚缺多节点管理。偏差 V2 已支持几何候选识别，施工缺陷分类仍待现场验证 |
| 橙色虚线 · 待实现 | 工作流、独立成果中心、通知中心，集中日志与追踪 |
| 灰色 · 外部应用 | 调用平台的业务系统和设备，图中不判定其开发进度 |

### 平台命名与兼容

平台中文名统一为“HDM算法平台”，英文缩写为 HDM。新数据库、角色、存储桶、服务和配置分别采用 `hdm_`、`hdm-` 或 `HDM_` 前缀，见[数据服务接入说明](docs/hdm-data-access.md)。旧路由、CLI 参数、坐标字段、指标 UID、环境变量、Compose 项目和数据卷标识按兼容接口处理。迁移时先提供别名并验证旧客户端、监控和数据恢复，再切换，不做全库字符串替换。

### 11.1 组件职责

| 模块 | 目标职责与边界 |
|---|---|
| 接入与身份 | Caddy、APISIX、JWT 统一入口。Rust 从可信身份解析项目和用户权限，每次上传、引用、查询、下载、删除均校验归属。保留 v1 和既有独立 API |
| Rust 平台服务 | 统一算法目录、任务、项目、数据集、参考地图、成果与 DAG 工作流。先用模块划分业务；仅在安全隔离或独立扩容有实际收益时拆服务 |
| PostgreSQL + PostGIS | PostgreSQL 保存项目权限、文件状态、版本、任务、执行尝试、事件和审计，作为任务状态的权威来源。当前空间块索引保存在可重建的 SQLite 缓存中。后续由 PostGIS 保存跨数据集空间范围和楼层元数据。记录坐标系、单位、原点和变换方向 |
| RustFS（S3 兼容） | 私有桶存原始文件、地图块、检查点与成果。业务只引用不可变文件 ID 和版本。数据库保存对象键、大小、校验和及关联关系，不逐点入库 |
| Redis + algo-runtime | 继续分离网关限流和计算准入。调度使用任务 ID、资源预算、优先级和租约。不得把大文件、Bearer 或存储密钥放入队列 |
| 计算节点 | Rust 管理独立 C++20 Worker。按输入规模估算 CPU、内存和临时磁盘，容器硬限制兜底。共享空间库已有流式读写、三维网格、LOD 与 ROI 查询。八叉树与通用坐标变换尚待实现。本地卷仅作可重建缓存 |
| 运行保障 | 复用 Prometheus、Grafana，逐步接入 OpenTelemetry 与集中日志。跟踪排队、峰值资源、存储错误、质量分布和恢复耗时；建立镜像回滚、数据库备份与对象恢复演练 |

### 11.2 文件服务与数据迁移

- P0 使用[增量迁移 0004](services/platform/hdm-data/migrations/0004_recovery_lifecycle.sql)。遵循[发布顺序](docs/hdm-data-access.md#p0-发布顺序)，不得混跑旧执行器与新执行器。内部投递路径不能注册到网关。数据库租约和投递 ID 共同保护任务，禁止在接管时直接取消旧投递。
- [恢复测试](tests/verify_recovery.py)使用临时 PostgreSQL 和离线 Rust 依赖，覆盖租约接管、重复发布、取消补偿、引用与回收。清理脚本只能操作本轮创建的合成项目。
- 2026-12-19 已备份平台库并执行 0004，数据与统一 API 镜像均为 0.4.0，持久任务偏差镜像为 2.0.1。六算法、偏差检测和文件回归见 [README](README.md)。RustFS 账号沿用对象读写权限，另按[策略模板](services/platform/hdm-data/policy.json)仅授权列举 `files/projects/`，对账返回三项零差异。
- 本次部署前后公网 frp 控制连接均被拒绝。入口恢复后须从公网复测健康、TLS、响应头和 Grafana 404。历史连接成功日志、空响应、内网直连均不能作为公网通过证据。

- [编排](compose.files.yaml) 依赖 [hdm-data 网络](compose.hdm.yaml)。仅迁移作业挂载迁移凭据。SQLx 迁移放在 [migrations](services/platform/hdm-data/migrations)，只新增递增版本，不修改已执行的 SQL。先在独立作业重复运行验证校验和与幂等性，再上线兼容服务。禁止在 API 启动时自动执行 DDL。
- [文件服务](services/platform/hdm-data/src/main.rs) 仅在内部网络开放。平台持有服务令牌，调用 [Rust 客户端](services/platform/unified-api/src/files.rs) 时必须从可信身份派生归属，禁止透传外部自报的归属头。该兼容接口仅按用户隔离，不能用于绕过项目授权。禁止将服务令牌或签名 URL 记录到日志。
- [统一文件中心](docs/file-center.md) 使用 [独立统一 API 实例](services/platform/unified-api/src/center.rs) 和 [存储后端](services/platform/hdm-data/src/center.rs)。只在 `hdm-front` 连接网关，后端只在 `hdm-data`。APISIX 使用[专项清单](gateway/apisix/file-center.json)同步，保持 JWT 必需，禁止信任客户端自报的用户和角色。修改接口时同批更新 [OpenAPI](services/platform/unified-api/src/center.json)、网关清单、[客户端](deploy/hdm_files.py)和测试。
- 单文件上限 64 GiB，分片 8 MiB，项目总容量 100 GiB。分片大小与存储键属于持久化格式，不能直接变更。文件 ID 不是权限凭证。每次操作从数据库核查成员资格，只有 ready 允许下载。普通删除须检查 V2 引用。就绪文件进入回收站，闲置上传自动转入回收站，显式取消上传则直接安排清理。目录消失后才可删除空项目。
- 验收覆盖[兼容接口](tests/verify_hdm_files.py)、[项目文件接口](tests/verify_file_center.py)、网关路由及现有任务 API。用不同用户验证撤权、跨项目访问、乱序、重复和冲突分片、重启续传、摘要失败及最终清理。禁止重启承载内存任务的 platform-api 进行文件测试。

### 11.2.1 后续接入与验收

1. **先验证网络与 TLS。** 平台 API 已在线接入隔离的 `hdm-data`，通过固定代理访问数据服务。[数据服务接入说明](docs/hdm-data-access.md) 记录 Docker 网段冲突、回环转发、证书兼容性和验收边界。保留 `compose.hdm.yaml` 叠加层。文件中心落地后按职责拆分访问范围。保持算法网络隔离，不向公网发布存储或管理端口。核验签发 CA 和证书 SAN，在实际客户端容器验证证书链，禁止跳过校验。
2. **隔离凭据。** 为平台配置独立的最小权限服务身份，限制到指定桶和前缀。管理凭据不得用于日常读写。端点、区域、桶名、寻址方式与 CA 路径以部署配置注入，密钥使用只读 secrets 文件。禁止把真实地址、密钥和签名 URL 写入仓库、日志、任务或示例。
3. **先做最小读写测试。** 从实际文件服务容器用合成小文件验证上传、对象元数据、下载、SHA-256 一致性、删除与越权拒绝。只清理本次测试产生的对象，保留现有业务数据。匿名 403 不能作为接入成功的依据。
4. **建立数据库迁移和文件目录。** 在已有 projects、members、project_files 和 file_parts 之上已有数据集及版本表。服务端生成对象键，上传完成后校验大小和内容摘要，校验通过才标为可用。分片 ETag 不作为整文件 SHA-256。支持断点续传、配额、未完成分片回收和孤立对象对账。
5. **打通首条业务链。** 用合成 BIM 转换产物注册参考点云，现场点云按文件 ID 提交配准，成果写回 RustFS 并按权限下载。外网客户端通过同源 HTTPS 文件接口分片传输，不返回内网存储地址。保留小文件上传兼容性，不全局取消网关大小限制。

### 11.3 后续里程碑与验收

| 顺序 | 实施内容 | 通过条件 |
|---|---|---|
| P0-01 任务可靠性（已部署） | 持久化任务、尝试、事件与成果引用。幂等键绑定调用方、输入版本和参数。租约超时可接管 | 六算法内网回归通过，过期执行器拒写在隔离数据库验证 |
| P0-02 文件生命周期（已部署） | 保护任务与数据集引用，记录回收、恢复及清理事件。对账只读 | 活动输入禁止退役，过期确认返回 409。真实对象存储回归通过 |
| P1 空间数据（已完成首期） | 分层分块、LOD 与本地缓存已上线。待完善 BIM 语义、坐标系校验和版本化参考地图。粗检索后仅加载候选区，原始点分块验证并流式输出 | 固定场景记录点数、峰值内存、冷/热 P95 与质量差异。先通过千万级测试，再开展亿级压测 |
| P1 配准 V2 | 保留 FFT 与 VGICP，增加楼层与区域检索、ROI、初始位姿、控制点、退化和多解检测 | 使用独立控制点与现场盲测，单列重复柱网、低重叠及错误接受率。任务完成与质量通过分开，仅 accepted 可自动应用 |
| P2 工作流与集群 | 编排地图构建、定位、偏差检测与工单流程。按实测瓶颈引入多节点、缓存亲和和可选 GPU，保留单机部署 | 断开计算节点后可恢复，重复事件不重复下发工单，数据库与对象联合恢复后成果可读，旧接口回归通过 |

每个里程碑同步维护配置模板、迁移与回滚步骤、中文指南、OpenAPI、网关清单和自动化测试。上线证据分别记录开发验证、目标环境验证及未覆盖项。
