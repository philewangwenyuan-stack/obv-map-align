# 统一算法与任务 API

六个算法的持久化任务、项目文件 ID 和版本管理见 [V2 指南](tasks-v2.md)。下文为 V1 兼容接口。

### 点云偏差分析扩展

启用文件服务叠加层后，`GET /api/v1/algorithms` 可查到 `point-cloud-deviation`。项目文件任务使用 `POST /api/v1/algorithms/point-cloud-deviation/tasks`，或在 `POST /api/v1/tasks` 增加 `X-HDM-Algorithm: point-cloud-deviation`。提交 JSON 中填写 algorithm、project_id、reference_file_id、aligned_file_id、aligned_in_metres 和可选 parameters。示例、限制和输出见[偏差引擎文档](../services/algorithms/point-cloud-deviation/README.md)。

使用 data.poll 查询 dev- 前缀的任务。GET /results、POST /cancel、POST /retry 和 DELETE 按任务路径操作。成功结果的 files 和 report_file_id 是项目文件 ID。当前列表仍由原实例返回，偏差任务请按 ID 查询。在线指南为 `/docs/point-cloud-deviation`，规范为 `/api/v1/algorithms/point-cloud-deviation/openapi.json`。

### 原有任务接口

[统一文件中心](file-center.md) 同样使用 `/api/v1`。项目、文件与续传操作的独立规范位于 `/api/v1/projects/openapi.json`。算法任务仍按原表单提交。

新业务从 APISIX 的 `/api/v1` 接入。在线调试打开 `/docs/v1`，下载 OpenAPI 3.1 使用 `/api/v1/openapi.json`。已有的三套算法路径、同步调用和返回结构保持兼容。地图放置仍走原 `/api/map-align/v1/place`。

## Postman 调用

1. 将环境变量 `baseUrl` 设为部署网关的 HTTPS 地址，末尾不带斜杠。集合 Authorization 选择 Bearer Token，填数字平台令牌。后续请求继承集合鉴权。开发环境若单独开启 API Key，使用 `X-API-Key`。
2. GET `{{baseUrl}}/api/v1/algorithms`，从 `data.items` 查看当前账号可用的算法、版本、输入、参数、文档。GET `/api/v1/algorithms/{code}` 查详情，追加 `/versions` 查当前可用版本。省略 version 使用默认版本。
3. POST `{{baseUrl}}/api/v1/tasks`，Body 选 form-data。让 Postman 自动设置含 boundary 的 Content-Type。以现场点云配准为例，添加下表三行。

| Key | 类型 | 值 |
| --- | --- | --- |
| task | Text | `{"algorithm":"point-cloud-registration","parameters":{"voxel_size_m":0.05}}` |
| reference_pcd | File | BIM 参考 PCD 文件 |
| moving_pcd | File | 现场移动 PCD 文件 |

4. HTTP 202 表示已受理。在 Post-response 脚本保存轮询路径，使用 `pm.environment.set("poll", pm.response.json().data.poll);`。每隔约 1 秒 GET `{{baseUrl}}{{poll}}`。
5. 当 `data.status` 为 `SUCCEEDED`，GET `{{baseUrl}}{{poll}}/results`。读取 `data.result` 中的原始报告，按需用同一凭证 GET 域名加 `data.files` 中的相对路径。BIM 转换直接下载 `data.files["model.pcd"]`。仅 `quality_status=ACCEPTED` 可直接应用位姿。遇到 `NEEDS_REVIEW` 应展示候选值并人工复核，`NO_MATCH` 表示无可用匹配。转换任务没有配准质量，返回 null。

### 拆分和工单调度

向同一任务入口发送 JSON，在 `inputs.request` 内传算法对象，最多 4 MiB。两个服务分别注册，均不依赖进程中最近一次拆分。

作业面拆分保留默认版本 `1.0.0`。新任务在顶层显式传 `"version":"2.0.0"`，将 [V2 参数](../services/api-docs/src/guides/workface-split.md) 放入 `inputs.request`。重试沿用原版本。V2 的复核提示需要结合几何结果处理。

1. 提交 [workface-split](../services/algorithms/workface-split/README.md)，取回 `data.result.orders` 和几何信息。
2. 将工单数组、机器人和原计划版本交给 [workorder-dispatch](../services/algorithms/workorder-dispatch/README.md)。已有工单必须按原队列顺序附带状态与机器人归属。默认仅增量追加。
3. 从结果检查 `queues`、`owner_changes`、`alerts` 和 `unassigned`。应用前须由数字平台原子核对 `plan_version`。重试使用旧输入，不会读取最新状态。

### 其他输入

| algorithm | File 字段 | task 文本示例 |
| --- | --- | --- |
| map-align | reference_pgm、reference_yaml、moving_pgm、moving_yaml | `{"algorithm":"map-align","parameters":{"reference_grid_pose_in_obv":{"x_m":3.282978,"y_m":-184.051813,"yaw_rad":0},"mode":"partial_overlap"}}` |
| obv-pcd | model，上传 LOD ZIP | `{"algorithm":"obv-pcd","parameters":{"resolution_m":0.05}}` |

地图参考位姿可传栅格左下角 `reference_grid_pose_in_obv` 或雷达原点 `reference_slam_origin_in_obv`，必须二选一。旋转以弧度输入。模式可选 auto、partial_overlap、interior_weighted、equal_walls、landmarks。也可用 `config_yaml` 字符串替代 mode。

小文件可选 Body → raw → application/json，以标准 Base64 直接替换占位符，去掉 data URL 前缀。原始上传与 Base64 不能重复提供同名字段。

```json
{
  "algorithm": "point-cloud-registration",
  "version": "1.0.0",
  "inputs": {"reference_pcd": "<Base64>", "moving_pcd": "<Base64>"},
  "parameters": {"pose_only": true}
}
```

远程 BIMBase 可传 `{"algorithm":"obv-pcd","inputs":{"access_token":"<临时 BIMBase 令牌>","manifest_urn":"<三维视图清单 URN>"}}`，或用 viewing 对象替代 manifest_urn。平台登录凭证仍在请求头中。远程请求不保留重试输入，需用新凭证重新提交。集成测试覆盖本地 ZIP，远程链路依赖实际 BIMBase 环境。

## 任务中心

以下路径相对 `/api/v1`。任务仅对提交身份可见。列表只包含通过统一入口提交的任务。旧路径提交的作业按原 poll 查。

| 方法 | 路径 | 行为 |
| --- | --- | --- |
| POST | /tasks | 创建任务并返回 202，每次调用新建一个 ID |
| GET | /tasks | 按创建时间倒序。可按 algorithm、status 筛选，offset 默认 0，limit 默认 20，范围 1–100 |
| GET | /tasks/{id} | 任务详情，含任务状态和复核标记 |
| GET | /tasks/{id}/progress | 与详情相同，progress 为 0–100，stage 表示执行阶段，排队时可能有 queue_position |
| GET | /tasks/{id}/results | 成功后获取业务结果与可用文件链接 |
| POST | /tasks/{id}/cancel | 无请求体，202 表示已请求取消，继续轮询确认 CANCELLED |
| POST | /tasks/{id}/retry | 无请求体，已结束且 retryable 时用原输入生成新 ID，retry_of 记录原 ID |
| DELETE | /tasks/{id} | 删除已结束的任务记录，最后一份引用释放后清除重试输入。算法侧文件按原保留策略独立过期 |

任务从 QUEUED 开始，执行中 RUNNING，终态为 SUCCEEDED、FAILED、TIMEOUT 或 CANCELLED。短任务可能在第一次轮询前完成。失败时查看 data.error.code、message、http_status。进度达到 100 只表示处理结束。状态读取持续失败可能导致平台记录为 FAILED，重试前检查上游，避免重复计算。

## 响应与错误

统一业务接口返回以下结构。request_id 标识单次请求，task_id 标识整次任务，timestamp 为 UTC 时间。示例省略部分任务字段。

```json
{
  "code": 0,
  "message": "success",
  "request_id": "example",
  "timestamp": "2026-12-13T02:00:00Z",
  "data": {
    "task_id": "10000000-0000-4000-8000-000000000001",
    "status": "QUEUED",
    "progress": 0,
    "poll": "/api/v1/tasks/10000000-0000-4000-8000-000000000001"
  }
}
```

HTTP 错误时 data 为 null。客户端先判断 HTTP 状态。APISIX 直接拒绝的请求（如 401、403、413、429）、健康检查、OpenAPI 和二进制下载沿用各自格式。

| code | 含义 |
| --- | --- |
| 0 | 本次调用成功 |
| 1001 / 1002 / 1003 / 1004 | 参数错误或输入被拒、请求过大、媒体类型不支持、缺网关身份 |
| 2001 / 2002 | 算法不可见或不存在、版本不可用 |
| 3001 / 3002 | 任务不可见或已过期、队列或容量已满 |
| 3003 / 3004 / 3005 | 状态冲突、算法结果过期、需要新 BIMBase 凭证 |
| 4001 / 4002 / 4003 | 算法通信异常、调度不可用、执行超时 |

## 部署与容量

- Rust Axum 服务位于 [unified-api](../services/platform/unified-api)，仅通过内网访问原算法异步接口。算法仍由现有 Redis 调度和 C++20 Worker 执行。APISIX 负责认证和入口限流。仅 `/api/v1/health` 可匿名检查此服务。禁止对外发布容器端口和内部取消接口。
- 启动时从 [服务清单](../gateway/apisix/services) 的 algorithm 段读取静态注册信息，按 digital_jwt 和 clients 过滤。每个算法目前注册一个版本。修改清单后重启 platform-api、api-docs 并重新同步网关。新增算法还须实现输入和结果适配。
- 升级前排空任务并下载结果。保留原 Compose 项目名及 JWT 覆盖文件，重建三个算法 HTTP 服务、platform-api 和 api-docs，执行 sync，验证 /api/v1/health、/docs/v1、无令牌拒绝和跨账号隔离。回退时同步恢复对应服务清单和镜像。
- 当前采用单实例、内存任务表，重启会丢失记录，已下发的计算可能继续。每个请求含表单边界或 Base64 开销最多 32 MiB，最多同时处理 4 个提交或重试。大文件需要单独的文件服务，当前不支持直接传 1 GB。
- Compose 默认 TASK_TTL_SECONDS=900（结束后保留 1–900 秒），TASK_MAX_COUNT=128（1–4096，包含已完成记录），TASK_INPUT_MIB=256（1–2048，仅重试输入，调大需同步规划容器内存）。容量用尽返回 429，取回结果后可删除终态任务。重试共享原文件缓存。
- 算法侧结果通常保留 15 分钟，也可能因数量或内存限制提前清理。尽快下载，结果过期时可能返回 410，原下载路径可能返回 404。
- [集成验证](../tests/verify_unified.py) 在空闲双点云 Worker 环境运行，需要环境变量 REG_HOST、OBV_ACCESS_TOKEN、OTHER_USER，后两者为不同测试身份的 JWT。依次传入 F3 LOD ZIP、对应 BIM PCD 和现场 PCD。脚本会真实创建与取消测试任务。
