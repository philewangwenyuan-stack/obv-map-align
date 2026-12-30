# 持久任务与数据集 V2

七种任务共用项目、文件 ID、任务列表和成果目录。入口为同源 HTTPS，使用数字平台 Bearer JWT。[V1](unified-api.md) 继续服务旧客户端，内存任务不自动迁移。V2 的独立 OpenAPI 位于 `/api/v2/openapi.json`，需登录。

## 调用

1. 按[文件中心](file-center.md)指南上传至同一个项目，等待文件状态为 ready。提交者需为 owner 或 editor。原六算法目录从 `GET /api/v1/algorithms` 获取。空间引擎只使用 V2，见 V2 OpenAPI 的 spatial 示例。
2. 使用 `POST /api/v2/tasks` 提交 JSON，添加请求头 `Idempotency-Key`，建议每次业务操作生成一个 UUID，网络重试复用原值。键长 1 至 100，在项目和用户内唯一。相同内容返回原任务 ID，不同内容返回 409。示例中的 ID 需替换成真实项目与文件 ID。

```json
{
  "project_id": "10000000-0000-4000-8000-000000000001",
  "algorithm": "point-cloud-registration",
  "inputs": {
    "reference_pcd": "10000000-0000-4000-8000-000000000002",
    "moving_pcd": "10000000-0000-4000-8000-000000000003"
  },
  "priority": 2,
  "parameters": {"pose_only": false}
}
```

3. 202 响应中的 `data.task_id` 为 UUID，`data.poll` 为相对路径。按该路径 GET 读取进度、执行尝试和事件。状态为 QUEUED、RUNNING、SUCCEEDED、FAILED 或 CANCELLED。仅质量结论 ACCEPTED 允许自动应用位姿。失败查看 error_code。优先级 0 至 9，默认 0，大值优先，不抢占运行中的任务。
4. 成功后 GET 轮询路径加 `/results`。data.files 是名称到文件 UUID 的映射，data.report_file_id 为 JSON 报告 UUID。用 `GET /api/v1/files/{id}/content` 下载，按 data.sha256 的文件名核对摘要。任务仅提交者且仍为成员可查，成果按项目授权。
5. `GET /api/v2/tasks` 可按 project_id、algorithm、status 筛选，offset 默认 0，limit 默认 20、最大 100。POST 轮询路径加 `/cancel` 请求取消，失败或取消后可 POST `/retry`，沿用原 ID。撤权后不得继续读取任务。

| algorithm | inputs 的键 | 说明 |
|---|---|---|
| map-align | reference_pgm、reference_yaml、moving_pgm、moving_yaml | 默认 2.0.0，parameters 指定参考位姿，支持 mode，不允许原始 config_yaml |
| obv-pcd | model | BIM ZIP，可设 resolution_m，禁止传上游令牌 |
| point-cloud-registration | reference_pcd、moving_pcd | 参考点云与待配准点云，参数沿用 V1 |
| workface-split | request | JSON 文件，默认 1.0.0，顶层 version 可选 2.0.0 |
| workorder-dispatch | request | JSON 文件，方案供业务侧确认 |
| point-cloud-deviation | reference_file_id、aligned_file_id，2.0.0 可加 bim_file_id | 顶层 aligned_in_metres 必须为 true，见[偏差参数](../services/algorithms/point-cloud-deviation/README.md) |
| point-cloud-spatial | cloud | [空间引擎](../services/algorithms/point-cloud-spatial/README.md) 支持米制 PCD、块边长、LOD 和 ROI，单文件上限 2 GiB |

偏差算法默认 1.0.0。使用 2.0.0 时必须传 parameters.inspection 及 BIM 面清单或内联有向面。详见[设计面契约](../services/platform/hdm-data/src/tasks/inspection.md)。成功返回 NEEDS_REVIEW、statistics、faces、clusters 以及项目文件 ID。点合格率只覆盖有可靠关联的点。

任务 JSON 上限 128 KiB。规划 JSON 文件上限 4 MiB。前五项输入合计上限 31 MiB，单个二进制输出归档上限 128 MiB。偏差分析每份输入上限 128 MiB、300 万点。原算法格式和资源约束继续生效。常见错误包括 400 请求契约、401 登录、403 写权限、404 不可见或未就绪、409 冲突、413 超限、422 无效输入及 429 限流。

## 版本管理

向 `POST /api/v2/datasets` 发送 project_id、name、kind、frame、unit、file_id。示例类型 point-cloud，坐标系 floor-1-local，单位 m。项目内同名数据集固定类型、坐标系和单位。新文件追加版本，同文件复用版本。返回 dataset_id、version_id、revision。用 `GET /api/v2/datasets?project_id={id}` 查询，支持 dataset_id 和 offset，每页 100 个版本。

任务可将任意输入槽从 inputs 移到 dataset_versions，值换成 version_id。两边不得重复。点云数据集要求 m，偏差分析同时引用两个版本时校验 frame 一致。裸文件的坐标系由调用方确认。每个版本引用一份文件，显式删除文件后版本保留摘要且 available 为 false。删除空项目会级联清除任务与版本记录。空间任务可以对单文件构建分块与 LOD 索引。数据集尚未支持多文件快照。

## 部署与恢复边界

- [编排](../compose.files.yaml) 中 hdm-tasks 使用 hdm-data 的 tasks 模式，零新增宿主端口。hdm-task-adapter 是隔离的 V1 执行适配实例。偏差服务直接按项目文件 ID 执行。V2 通过[独立清单](../gateway/apisix/tasks-v2.json)发布，不替换原任务路由。
- 按[数据层发布顺序](hdm-data-access.md#p0-发布顺序)构建共享镜像，完成 0004 迁移再启用新执行器。专项同步为 `docker compose run --rm --no-deps --pull never sync python -B /gateway/sync.py tasks`。回退先停新提交，排空后撤下 hdm-tasks-read-jwt 和 hdm-tasks-write-jwt，再停新增实例。保留迁移和已归档成果。
- PostgreSQL 的 QUEUED 记录兼作事务待调度事件，两个执行循环按优先级认领。30 秒租约，定时续租，过期重新认领，发布前校验租约和成员。单次尝试上限 35 分钟，部分服务错误和限流会延迟 4 秒再试，累计尝试达到 3 次后不再自动重试。人工重试保留历史。
- 接管时优先查询已记录的上游任务。提交响应丢失时，使用同一投递 ID 重发至内部适配器。适配器校验归属并复用本实例中的任务。上游重启或任务过期仍可能重算，C++ 内核没有中间检查点。
- 发布事务在写入成果引用后再次核对租约和任务状态。失去租约时回滚，旧执行器不得取消接管者使用的上游任务。取消清理失败后由持久队列重试。租约过期计入失败预算，人工重试重新校验输入状态和摘要并重置预算。
- 文件写入与成果发布分开，中断可能留下未引用文件。对象对账不能判断业务是否仍需这些文件，禁止直接批量删除。用[隔离测试](../tests/verify_recovery.py)验证恢复与引用保护，不在生产执行故障注入。
- [HTTPS 验收脚本](../tests/verify_tasks_v2.py) 使用两个独立测试身份和合成数据。生产发布需另做故障恢复、并发、备份还原和旧接口回归演练。
