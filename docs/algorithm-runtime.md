# 算法开发框架与调度接口

业务接入见 [统一 API 与任务中心](unified-api.md)。统一任务 ID 与原服务 job_id 独立。调度沿用同一 Redis 预算，内部取消路径仅供 platform-api 使用。

## 开发边界

| 层 | 技术 | 职责 |
|---|---|---|
| 入口 | APISIX | 原有 JWT 或 API Key、路由、限流和审计，写入 X-Consumer-Username |
| 算法服务 | Rust 1.88、Axum、Tokio | HTTP、上传校验、创建私有工作目录、隔离用户、查询与下载、启动和监督子进程 |
| 公共库 | services/runtime，Rust | 解析 YAML、排队、配额、租约、进度、指标及通用异步响应 |
| 算法内核 | C++20 | 文件解析、几何和数值计算、并行、缓存、输出文件、报告阶段。BIM 的 Viewing 资源读取仍由原有 libcurl 实现 |
| 准入 | redis-task、Lua | 按序排队，原子判断各服务共享的线程、内存和并发预算 |
| 监控 | Prometheus、Grafana | 运行与排队数、Worker、耗时及失败。资源实际用量看 cAdvisor |

每种算法单独一个容器、一个 Rust 进程和自己的 C++ Worker 池。共享调度逻辑嵌入服务，Redis 统一裁决，不需要新增公网端口。服务间只共享配额数据，不共享用户文件。网关的 redis 继续单独限流。

## 配置和生命周期

编辑 [scheduler.yaml](../services/runtime/scheduler.yaml)。所有服务必须挂载同一份配置。ALGO_CONFIG_PATH 可指定宿主机 YAML。修改后排空任务，重建三个算法容器。配置在启动时读取。

| 参数 | 语义 |
|---|---|
| cpu_threads / memory_mib | 全局运行任务预算，默认 24 线程和 6144 MiB。按部署机调整 |
| max_running / max_queued | 全局最多运行 6 项、等待 24 项 |
| sync_wait_s / async_wait_s | 同步最多等待 10 秒，异步默认 120 秒。同步支持 1–10 秒，异步支持 1–600 秒 |
| min_workers / max_workers | 启动预热及空闲保底数量、单算法并发上限。地图 1–2，点云 0–2，BIM 0–1 |
| idle_s | 不再使用的超额进程在空闲超时后回收，扫描间隔约 1 秒，进程私有缓存随之释放 |
| threads / memory_mib | 每个运行任务预留的线程数与估算内存。地图上限 64 线程，点云上限 16，BIM 当前固定 1 |
| queue | 本地额外槽位。上传和等待中的任务也可能占用槽位。最大在途量为 max_workers + queue |

非空的 OBV_WORKERS、OBV_SOLVER_THREADS、PCD_WORKERS、PCD_THREADS 仍优先于 YAML。要完全交给 YAML 管理，请移除这些覆盖值。PCD_THREADS 允许按槽位配置 8,4，调度按最大值 8 保守预留。PCD_MEMORY_LIMIT 仍是容器硬限制。预算不包括缓存、排队文件、结果、HTTP 开销及系统线程，留足余量。内存按声明值预留，不自动测算文件的实际内存需求。BIM 增加并发时同时调整 Compose 内存和 tmpfs。

每个任务进入有序集合，先到且能装进剩余资源的任务先运行。若队首任务装不下，后续小任务可先行。等待中的服务约每 100 ms 重新申请。排队项 5 秒不续约失效，运行租约 180 秒，运行总超时 153 秒，地图和 BIM 单次 Worker 超时 120 秒，点云 150 秒。正常结束主动释放，进程意外退出依赖过期回收。Redis 不可达时拒绝新计算。未设置 ALGO_REDIS 的本地调试仅有本地并发控制。

**持久性边界**　redis-task 启用 AOF everysec，只保存调度元数据。输入和结果仍在单实例临时目录或内存中。重启服务会丢失对应任务及文件，无法自动续跑。请先下载结果，避免直接横向复制容器。保留 32 MiB HTTP 上传限制，不支持直接上传 1 GB 文件。

## HTTP 兼容和异步调用

保留原 POST 请求头、请求体、同步返回及旧版根路径。异步调用在原 POST 上加 `Prefer: respond-async`。点云也可继续在 multipart 的 options 中传 `{"async":true}`。鉴权沿用当前部署，以下以 JWT 为例。请使用提交任务的同一身份访问返回的相对路径。

| POST 地址 | 请求体 | 同步结果 |
|---|---|---|
| /api/map-align/v1/place | JSON | 放置位姿 |
| /api/map-align/v1/align | JSON | 二维配准结果 |
| /api/map-align/v2/align | multipart | 二维配准结果 |
| /api/obv-pcd/v1/convert | ZIP、multipart 或 Viewing JSON | 原始 PCD 附件和 X-PCD-* 统计头 |
| /api/point-cloud-registration/v1/align | multipart | 位姿、质量和文件链接 |

```sh
curl -fsS "$BASE_URL/api/obv-pcd/v1/convert" \
  -H "Authorization: Bearer $JWT" -H 'Prefer: respond-async' \
  -H 'Content-Type: application/zip' --data-binary @model.zip
```

异步提交成功返回 HTTP 202。示例中的任务 ID 已缩短。

```json
{"job_id":"job123","status":"queued","stage":"queued","progress":0,"elapsed_ms":0,"poll":"/api/obv-pcd/v1/jobs/job123"}
```

1. GET 返回的 poll 路径。建议间隔 1–2 秒，收到 429 后退避。queue_position 为等待序号快照，从 1 开始，首次响应可能尚未分配。
2. 地图与 BIM 的 status 经 queued、running 进入 completed 或 failed。结束后有 http_status 和 result。GET result 即 /api/{算法}/v1/jobs/{id}/result，返回原 HTTP 状态、内容和业务头。未就绪返回 409。
3. 点云保留原 status 语义。排队和执行均为 running，通过 stage 区分。结束时直接读取 accepted、needs_review、no_match 或 failed 等业务状态及 files。若 defer_files 先返回位姿，继续轮询至 files_status 不再是 pending。下载沿用 /api/point-cloud-registration/v1/jobs/{id}/files/{name}。needs_review 的 candidate_pose 只能供复核。
4. progress 是 0–100 的阶段刻度，依据实到事件更新，不表示剩余时间。点云依次经历 reading、coarse_registration、fine_registration、validation、writing，BIM 有 reading、sampling、writing，地图配准有 preparing、matching、overlay。快速阶段可能在两次轮询之间完成。最终 100 表示任务结束，成功与否看状态。

```sh
curl -fsS -H "Authorization: Bearer $JWT" "$BASE_URL$POLL"
curl -fS -H "Authorization: Bearer $JWT" "$BASE_URL$RESULT" -o model.pcd
```

任务结束后通常保留 15 分钟。地图和 BIM 各保留最近 6 项且累计响应不超过 192 MiB，单项最大 96 MiB。点云保留最近 max(6, Worker 上限) 项。容量不足时提前淘汰。跨用户、过期或不存在返回 404。认证和网关限流沿用原策略。队列满或等待超时对应 429，调度不可用 503，运行总超时 504。异步接收后出现的错误通过状态或结果返回。

## 新算法接入

1. 在 services/algorithms/算法名 下建立 solver 或 src、http、tests、Dockerfile 和 README。使用 C++20 实现单任务 CLI 和循环 Worker。输入用 Rust 生成的目录或受控命令，stdout 只写可解析协议，诊断输出到 stderr，禁止写入凭证。
2. Rust http/Cargo.toml 引入 algo-runtime，路径 ../../../runtime。参考 obv-pcd 的 convert 和 Worker。启动调用 init、cleanup，使用 submit 包装计算，Progress.set 上报阶段，lookup 提供两个只读接口。自定义多文件协议参考点云服务的 reserve、schedule、finish。提交时不要把整个文件放入 Redis。
3. 在 scheduler.yaml 增加算法条目，扩展 runtime 的名称和环境变量映射。线程数传给 C++ 并限制底层并行库。运行超时要小于租约。为子进程设置 kill_on_drop，失败时丢弃失效管道，空闲池定时回收。
4. 构建上下文为 services，Dockerfile 指向 algorithms/算法名/Dockerfile。Compose 合并 runtime 和 runtime-env 两个锚点，接入 algorithms、tasks、metrics 内网。仅有访问外部资源需求的服务加入专用出口。
5. 在 gateway/apisix/services 注册原业务路径和 digital_jwt。使用通用异步查询时设置 async_jobs 为 true，自定义路径使用 routes。加入 Prometheus 抓取 /metrics。健康检查与接口文档一起提交。
6. 用隔离测试凭据验证同步与异步结果等价、跨用户 404、过载、回收、网络失败和业务复核。services/runtime/tests 下的脚本覆盖资源配额和跨算法排队。

## 更新部署

在平台根目录沿用原有 COMPOSE_FILE 和凭证。JWT 部署需包含 compose.jwt.yaml 及原有覆盖文件。以下操作应在排空任务后执行。

```sh
docker compose config -q
docker compose build map-align obv-pcd point-cloud-registration
docker compose up -d redis-task map-align obv-pcd point-cloud-registration
docker compose up -d --force-recreate gateway
docker compose run --rm --no-deps sync
docker compose --profile monitoring up -d --force-recreate prometheus grafana
```

Grafana 打开 /d/obv-tasks 查看队列和资源调度。预留量与实际使用量分别观察，短任务可能落在两次抓取之间。Redis 不发布端口。服务健康接口仅表示 HTTP 存活。更新网关地址后等待 DNS 刷新，确认三条健康路径均返回 200 再恢复流量。
