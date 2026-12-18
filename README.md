# HDM算法平台

新接入请看 [统一 API 与 Postman 示例](docs/unified-api.md)。用 `GET /api/v1/algorithms` 获取算法清单，`POST /api/v1/tasks` 提交任务。在线文档入口为 `/docs/v1`。已有算法接口继续可用。

平台英文缩写为 **HDM**（High-Definition Map）。新部署参考[数据服务接入说明](docs/hdm-data-access.md)。

## 系统架构

[![平台目标架构。绿色为已实现，蓝色为部分实现，橙色虚线为待实现，灰色为外部应用。](docs/images/platform-architecture.svg)](docs/images/platform-architecture.svg)

[查看矢量原图](docs/images/platform-architecture.svg) · [目标架构与交付顺序](AGENTS.md#11-平台目标架构与交付顺序)

五个算法服务均已接入统一 API，采用 Rust HTTP 和 C++20 Worker。APISIX 使用 etcd 存储路由与凭证，Redis 负责网关限流，独立的 `redis-task` 协调计算资源。

蓝色节点标明现有能力和升级目标。**文件目录已持久化，算法任务仍保存在单实例内存中。**

### 内部文件服务

[hdm-files](services/platform/hdm-data) 通过 SQLx 在 PostgreSQL 中记录文件归属、大小、SHA-256 和状态，内容保存在 RustFS 私有桶。上传后回读比对，校验通过才允许下载。单文件上限 8 MiB，最多同时处理 4 个文件请求。服务只接入隔离网络，无宿主机端口和公网路由。

[统一 API 文件客户端](services/platform/unified-api/src/files.rs) 已通过独立容器联调。现有任务接口继续使用原有输入和结果，尚未自动归档，也未开放按文件 ID 提交任务。分片、断点续传与异常对象对账仍待实现。

部署顺序、迁移权限与验证步骤见[数据服务接入说明](docs/hdm-data-access.md)。[文件接口验收](tests/verify_hdm_files.py)覆盖摘要、跨用户拒绝、容量限制和清理。

<details>
<summary>展开仓库目录</summary>

```text
hdm-algorithm-platform/
├── gateway/                 # API 网关
│   └── apisix/
│       ├── services/        # 服务注册清单
│       ├── config.yaml
│       ├── obv_jwt.lua
│       └── sync.py
├── services/
│   ├── platform/unified-api/ # Rust 统一入口、算法注册与任务中心
│   ├── api-docs/            # Scalar 接口文档中心
│   ├── runtime/             # Rust 调度库、YAML 及 Redis 准入脚本
│   └── algorithms/
│       ├── map-align/       # 地图配准
│       ├── obv-pcd/         # BIM 转点云
│       ├── workface-split/  # 作业面拆分
│       ├── workorder-dispatch/ # 工单分配与重调度
│       └── point-cloud-registration/ # 三维点云配准
├── monitoring/
│   ├── grafana/             # 可视化仪表盘
│   ├── prometheus/          # 指标采集
│   └── blackbox/            # 主动健康探测
├── examples/                # 新服务接入示例
├── secrets/                 # 独立密钥管理
├── tests/                   # 自动化验证
├── docs/                    # 平台文档
├── compose.yaml
├── compose.jwt.yaml
└── README.md
```

</details>

[在线接口文档中心与接入规范](docs/api-docs.md) · [算法开发框架、调度与任务 API](docs/algorithm-runtime.md) · [调度 YAML](services/runtime/scheduler.yaml) · [接入 HTTP 和 WebSocket](docs/onboarding.md) · [开启可视化监控](docs/monitoring.md) · [数字平台鉴权](docs/digital-jwt.md)

升级时沿用原项目目录、Compose 项目名、命名卷和 secrets。算法服务源码位于 services/algorithms。先备份 etcd 和配置，按原部署保留 JWT 覆盖文件。更新后重建服务并重启 gateway，确认 sync 成功。监控仍通过 monitoring profile 显式开启。

## 服务器部署

见 [迁移和验收](deploy/README.md)。服务还包括 [点云转换](services/algorithms/obv-pcd/README.md) 和 [点云配准](services/algorithms/point-cloud-registration/README.md)。

[作业面拆分](services/algorithms/workface-split/README.md) 与 [工单分配](services/algorithms/workorder-dispatch/README.md) 可通过 [统一任务 API](docs/unified-api.md) 独立调用。调度默认保留已分配队列，仅返回计划建议。

## 仅本机开发（独立环境，API Key）

在 Linux 或 WSL 的平台根目录运行，使用 Docker Compose v2。已有旧版 `secrets/api-keys` 时直接复用该文件。默认宿主端口为 127.0.0.1:8765，切换前先释放旧端口，或用 `OBV_PORT=18765` 做并行验收。

```sh
mkdir -p secrets
if [ ! -f secrets/api-keys ]; then
  (umask 077; printf 'obv-backend %s\n' "$(openssl rand -hex 32)" > secrets/api-keys)
fi
export OBV_API_KEY="$(awk 'NR==1 {print $2}' secrets/api-keys)"
docker compose -f compose.yaml up -d --build
docker compose -f compose.yaml logs sync
curl --fail --retry 15 --retry-all-errors --retry-delay 2 http://127.0.0.1:8765/health
```

`init` 和 `sync` 是一次性任务，正常退出码为 0。先确认 sync 输出 Configured，再接入流量。默认本机 HTTP，远程访问应由受控入口终止 TLS。管理 API 仅监听网关容器内的 127.0.0.1:9180。配置项见 [.env.example](.env.example)。

## 数字平台统一登录

通过 [JWT 部署与 Postman 调用](docs/digital-jwt.md) 启用 HS256 Bearer Token。服务器组合配置仅接受 Bearer Token。下方 API Key 示例只适用于单独使用 compose.yaml 的本机开发环境。

## 调用地图配准

```sh
curl --fail-with-body -H "X-API-Key: $OBV_API_KEY" \
  -F 'reference_pgm=@reference.pgm' -F 'reference_yaml=@reference.yaml' \
  -F 'moving_pgm=@moving.pgm' -F 'moving_yaml=@moving.yaml' \
  -F 'options={"reference_grid_pose_in_obv":{"x_m":3.282978,"y_m":-184.051813,"yaw_rad":0}}' \
  http://127.0.0.1:8765/api/map-align/v2/align -o result.json
```

| 请求 | 平台路径 | 兼容路径 |
|---|---|---|
| GET 健康检查 | /api/map-align/health | /health |
| POST 放置 | /api/map-align/v1/place | /v1/place |
| POST JSON 配准 | /api/map-align/v1/align | /v1/align |
| POST 文件配准 | /api/map-align/v2/align | /v2/align |

仅 `accepted` 可以直接应用。对 `needs_review` 查看候选位姿和原因，`no_match` 无可用匹配。完整说明见 [API](services/algorithms/map-align/docs/API.md)、[OpenAPI](services/algorithms/map-align/docs/openapi.yaml) 和 [服务构建及 CLI](services/algorithms/map-align/README.md)。

## 平台目录

- [gateway/apisix](gateway/apisix) 包含 APISIX 配置、服务注册清单和 Admin API 同步工具。
- [services/algorithms/map-align](services/algorithms/map-align) 包含地图算法、接口、配置和独立 Dockerfile。
- [monitoring](monitoring) 包含主动探测、Prometheus 和四套 Grafana 仪表盘。
- [examples/jobs.json](examples/jobs.json) 示范 REST、动态参数和 WebSocket 路由。
- [compose.yaml](compose.yaml) 编排网关、控制网络、算法网络和监控网络。
- [tests/verify_routes.py](tests/verify_routes.py) 用现有 v1 请求文件对比四条配准路径的完整 JSON 和叠加图。

```sh
python3 tests/verify_routes.py align-request.original-pgm.json
```

密钥轮换、监控、服务扩展及部署边界详见 [平台运维](docs/operations.md)。

## 本部署（公网 HTTPS + frp 隧道）

当前环境为「内网主机 + 公网服务器 + 出站隧道」形态：内网出口位于 CGNAT 之后，无法做端口映射，因此由内网主动连接公网服务器的 frps，公网流量经隧道回到内网 Caddy 终结 TLS。

**入口**

| 项 | 值 |
|---|---|
| 公网 API | `https://<域名>:<OBV_PUBLIC_PORT>/api/map-align/v1/align`（本环境 8443） |
| 鉴权 | 仅 JWT：`Authorization: Bearer <数字平台 Access Token>` |
| 局域网网关 | `https://<域名>:<OBV_PUBLIC_PORT>`，域名须解析到内网入口 |
| Grafana | `https://<域名>:<OBV_PUBLIC_PORT>/grafana/`，仅限内网直连 |

> 公网端口用 **8443** 而非 443：现场出口对 443 上的 TLS 有策略性干扰（明文可通、TLS 被 RST），8443 实测正常。判定方法与换端口步骤见部署手册第 8 章。

部署步骤与验收见 [迁移说明](deploy/README.md)。
