# HDM算法平台

新接入请看[持久任务与数据集 V2](docs/tasks-v2.md)。[原统一 API 与 Postman 示例](docs/unified-api.md)继续可用。

平台英文缩写为 **HDM**（High-Definition Map）。新部署参考[数据服务接入说明](docs/hdm-data-access.md)。

## 系统架构

[![平台目标架构。绿色为已实现，蓝色为部分实现，橙色虚线为待实现，灰色为外部应用。](docs/images/platform-architecture.svg)](docs/images/platform-architecture.svg)

[查看矢量原图](docs/images/platform-architecture.svg) · [目标架构与交付顺序](AGENTS.md#11-平台目标架构与交付顺序)

启用文件服务叠加层后，原有六个算法和新增的点云空间处理都可通过 V2 持久任务调用，采用 Rust HTTP 和 C++20 Worker。APISIX 使用 etcd 存储路由与凭证，Redis 负责网关限流，独立的 `redis-task` 协调计算资源。

蓝色节点标明现有能力和升级目标。

### 大规模点云处理

[空间引擎使用指南](services/algorithms/point-cloud-spatial/README.md) · [C++20 空间库](services/spatial-core) · [千万点验收](tests/verify_spatial.py)

在 `POST /api/v2/tasks` 中指定 `point-cloud-spatial`。通过文件 ID 或数据集版本提交米制 PCD，获得按块排列的点云、分块目录和 JSON 报告。默认保留原始点，可选三级体素采样和三维 ROI。每次访问均校验项目权限，缓存命中时复用本地索引。

2026-12-20 内网实测使用 1,000 万点合成网格，经文件中心上传 15 个分片。首次 LOD1 输出 125 万点、64 个块。随后通过数据集版本查询，原始层 ROI 跨 4 个块返回 2,048 点，逐点核验通过。LOD3 输出 31,752 点。两次查询均命中缓存，成果从 RustFS 回读并核对 SHA-256。

单次合成回归从提交到轮询成功，冷启动 LOD1 约 18.3 秒，缓存命中的原始层 ROI 约 6.1 秒，LOD3 约 8.2 秒。统计不含首次上传和调用方下载。空间执行器容器内存峰值约 356 MiB。样本规则且密集，三次查询的输出规模不同，不能据此估算缓存加速比或现场 P95。

空间任务单文件上限 2 GiB，1 亿点是保护上限，尚未做亿级验收。原有配准和偏差分析仍有各自的点数和文件大小限制。可先按区域裁剪或选取合适层级，再把 `cloud.pcd` 的文件 ID 交给下游。

### 持久任务与数据集 V2

[接入指南](docs/tasks-v2.md) · [迁移](services/platform/hdm-data/migrations/0003_tasks.sql) · [验收脚本](tests/verify_tasks_v2.py)

六个算法统一使用 `POST /api/v2/tasks`，通过项目文件 UUID 或数据集版本提交。PostgreSQL 保存任务、租约、尝试、事件和输入输出摘要，RustFS 保存报告及计算成果。使用 `GET /api/v2/tasks` 查询本人任务，`/api/v2/datasets` 管理版本。独立规范为 `/api/v2/openapi.json`。原 V1 任务继续在内存中运行，不自动迁移。

**2026-12-19 内网发布记录**　P0-01 和 P0-02 已部署。迁移前备份了平台数据库，校验 SHA-256 并用 pg_restore 完整读取归档。SQLx 已成功执行到 [0004](services/platform/hdm-data/migrations/0004_recovery_lifecycle.sql)。数据库连接使用 TLS 1.3，空间扩展为 PostGIS 3.6.4。

| 验收范围 | 实测结果 |
|---|---|
| [六算法合成回归](tests/verify_tasks_v2.py) | 内网 HTTPS 经统一任务中心、PostgreSQL 和 RustFS 完成工作面划分、工单调度、地图配准、BIM 转点云、点云配准及偏差分析。六项首次尝试均成功，成果回读摘要一致。两项配准均为 ACCEPTED |
| 任务与检测 | 幂等提交、跨用户隔离、异常输入、取消与重试通过。[偏差 V2](tests/verify_inspection.py) 的构件清单、负偏差和 V1 兼容通过，检测样本为 NEEDS_REVIEW |
| [文件生命周期](tests/verify_file_center.py) | 33,555,457 字节分片续传、撤权、摘要错误、回收、过期确认拒绝及恢复通过。三个合成项目已清理，对账多余、缺失、不完整均为 0 |
| 访问边界 | 42 个接口契约通过。切换期间 90 轮内网抽检正常。发布前公网 frp 控制连接已被拒绝，发布后仍未恢复。直连公网侧 Caddy 的健康请求为 200，Grafana 为 404，外网端到端验收未通过 |

租约接管与失效执行器拒写仅在隔离环境演练。未在生产注入故障，尚未进行并发压测或备份恢复演练。

- [P0-01 任务恢复](docs/tasks-v2.md)复用投递 ID，过期执行器不能发布成果。取消失败会保留清理记录。算法没有内部检查点，上游丢失任务时可能重算。
- [P0-02 文件保护](docs/file-center.md)阻止普通删除引用中的文件。就绪文件删除后默认保留 30 天，未完成上传默认闲置 14 天后进入回收站。回收站仍占配额。
- 升级前按[数据层发布顺序](docs/hdm-data-access.md#p0-发布顺序)构建共享镜像并执行 0004 迁移。

### 点云偏差分析 V2

通过 [持久任务接口](docs/tasks-v2.md) 提交 `point-cloud-deviation` 并显式指定 `version: "2.0.0"`。输入为同一米制坐标系的参考与已配准现场 PCD，加有向 BIM 设计面清单。清单可使用项目文件 ID 或内联面数组。省略版本继续用 1.0.0。

[检测参数与 BIM 清单](services/platform/hdm-data/src/tasks/inspection.md) · [请求及结果](services/algorithms/point-cloud-deviation/README.md) · [端到端验收](tests/verify_inspection.py)

V2 按构件返回正负偏差、RMSE、绝对偏差 P95/P99、点合格率、拟合平整度和墙面垂直度。按异常簇估算投影面积与体积，输出爆模、障碍物及凹陷候选。红色表示沿法向凸出，蓝色表示反向凹入。未关联点独立保存。筛查结果均需复核，工程验收需采用项目规定的测量方法。

### 点云偏差分析 V1 与建筑范围裁剪

[point-cloud-deviation 使用指南](services/algorithms/point-cloud-deviation/README.md) · [真实环境验收](tests/verify_deviation.py) · 在线文档 `/docs/point-cloud-deviation`

以同一坐标系、单位为米的 BIM 采样点云和已配准现场点云为输入。通过 `POST /api/v1/algorithms/point-cloud-deviation/tasks` 提交项目和文件 UUID。支持自定义毫米偏差区间、三维聚类、偏差热力图及逐簇 PCD 导出。返回文件中心 UUID 和可追溯的 JSON 报告。每份 PCD 上限 128 MiB、300 万点。

建图时可按建筑 XY 轮廓和高程分出内部、边界带和外部点，保留原始扫描。未提供边界不自动裁剪。偏差是到最近参考采样点的无符号距离，不能直接判定爆模、平整度或障碍物类别。

### 统一文件中心

通过 `/api/v1/projects` 管理项目及成员，通过 `/api/v1/files/{id}` 查询、续传和下载文件。项目负责人管理成员和全部文件，编辑者可上传并管理自己的文件，只读成员可查看和下载。所有请求使用数字平台 JWT。

[文件中心](services/platform/hdm-data/src/center.rs) 用 SQLx 将项目、文件 UUID 和分片进度存入 PostgreSQL，内容按 8 MiB 分片写入 RustFS 私有桶。断线后按原 ID 只补缺片。后台逐片回读并核对整文件 SHA-256，只有 `ready` 文件允许下载。单文件上限 64 GiB，每项目 100 GiB。七种持久任务均可按项目文件 ID 读写，计算限制以各自接口为准。

[接入指南与权限表](docs/file-center.md) · [Python 续传客户端](deploy/hdm_files.py) · [OpenAPI 3.1](services/platform/unified-api/src/center.json) · [真实环境验收](tests/verify_file_center.py) · [部署与迁移](docs/hdm-data-access.md)。在线规范使用受保护的 `/api/v1/projects/openapi.json`。原内部 `hdm-files` 接口仍保留 8 MiB 小文件限制。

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
