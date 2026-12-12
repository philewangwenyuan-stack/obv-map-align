# 三维点云配准

以米为单位，输入重力已对齐、Z 向上的单层建筑局部坐标点云。参考图固定，移动图按列向量公式 p_ref = R p_moving + t 变换。返回的平移是移动坐标系原点在参考系中的位置。旋转矩阵为 Rz(yaw) Ry(pitch) Rx(roll)。不估计尺度和镜像。

## 接入

平台根目录沿用原 Compose 文件组合和部署环境，确保 APISIX 已运行。只构建此服务，避免同时重建其他算法。

```sh
docker compose up -d --build point-cloud-registration
docker compose run --rm --no-deps sync
curl -fsS "$BASE_URL/api/point-cloud-registration/health"
```

已加入 Prometheus 的网关健康探测。监控启用时需重启 Prometheus 加载新配置。JWT 由 APISIX 校验，后端仅使用网关写入的 X-Consumer-Username 隔离任务。不要将容器直接发布到公网。按既有网关策略使用同一用户凭据查询和下载。

## Worker 并发设置

[统一调度与异步接口](../../../docs/algorithm-runtime.md)。新部署默认使用 scheduler.yaml，已有环境中的非空值优先。

在平台根目录的 .env 设置参数，执行 `docker compose up -d --no-deps point-cloud-registration` 重建服务。首次升级使用上面的构建和同步步骤，保留 JWT 覆盖配置。该操作清空内存缓存和临时文件，应先等任务结束并下载文件。

```dotenv
PCD_WORKERS=2
PCD_THREADS=4
PCD_MEMORY_LIMIT=4g
```

| 变量 | 默认值 | 说明 |
|---|---|---|
| PCD_WORKERS | 2 | 每容器 1 到 8 个求解槽，最多同时处理等量请求 |
| PCD_THREADS | 8 | 每个 C++ 进程 1 到 16 个 OpenMP 线程。单个数字统一设置，也可用 8,4 给两个槽分别分配 8 和 4 个线程 |
| PCD_MEMORY_LIMIT | 4g | Docker 容器内存上限，包含求解进程、Rust HTTP 服务和容器临时文件 |

线程数限制并行度，不独占或绑定 CPU。空闲槽按最近释放优先复用，按需创建 C++ 进程。空闲超出 180 秒回收。繁忙时进入有限队列，超限才返回 429。客户端可限制并发并对 429 退避重试。一个槽出错或超时不会重用失效管道，下一次请求在该槽创建新进程。各槽独立保存最近一次参考文件，因此同一 BIM 首批并发可能全部未命中。相同任务无固定槽位。网关同时限制单路由 8 并发及每用户 4 次/秒、突发 8 次。异步轮询和下载也受网关限制。不要用增加容器副本替代进程池，任务和文件仅在当前实例中。

GET /api/point-cloud-registration/health 中 workers 为配置槽数，threads 按槽列出线程上限，available 是当前可接受新任务的槽数，包含尚未启动子进程的槽。运行时关注容器内存和 /tmp 容量，尤其是更大的点云和不同模型交替请求。

### 三层样本压测参考

在 i7-10700 的 WSL 环境（16 个逻辑核）经本机 APISIX + JWT 调用。所有组合各重建一次算法容器，冷启动同时发出与 Worker 数量相同的完整配准请求，再让同等数量的客户端循环提交。请求含同一对 BIM 与现场 PCD，共约 15.25 MiB，生成全部三个文件，下载时间另计。每项 12 次热请求，8×2 为 16 次。P95 采用最近秩，本组小样本中等于最大值。容器峰值取 cgroup v2 memory.peak，含常驻缓存、上传与临时文件。

| 进程 × 线程 | 热吞吐 次/s | 热平均 s | 热 P95 s | 峰值 MiB |
|---|---:|---:|---:|---:|
| 1 × 8 | 0.791 | 1.265 | 1.320 | 609 |
| 2 × 4 | 0.885 | 2.251 | 2.349 | 982 |
| 2 × 8 | 0.876 | 2.273 | 2.471 | 1040 |
| 4 × 2 | 0.932 | 4.138 | 4.982 | 1718 |
| 4 × 4 | 1.021 | 3.892 | 4.163 | 1798 |
| 8 × 2 | 1.024 | 7.727 | 8.124 | 3388 |

旧版测试保留 1×8 以降低交互延迟。此硬件批处理建议从 4×4 起步。8×2 首次压测遇到一次 429，表中为重跑成功且无重试的一轮。压测均保持 needs_review；本次比对的是相同算法的多进程一致性。不同 CPU、模型大小、上传带宽和参考图命中率均会改变结果。

## POST /api/point-cloud-registration/v1/align

也可加请求头 `Prefer: respond-async`。异步返回的 status 在等待和运行时均为 running，stage 为 queued 表示排队，queue_position 表示最近一次等待序号，progress 为 0–100 阶段进度。

multipart/form-data 上传两个 PCD 文件和可选的 options 文本。请求总长上限 32 MiB。支持 binary 小端或 ASCII 的 PCD，必须有 float32 的 x y z，支持 float32 intensity。单文件最多 300 万点。暂不支持 binary_compressed。前端不要手填 multipart 边界。

```sh
curl --fail-with-body -H "Authorization: Bearer $JWT" \
  -F 'reference_pcd=@HNLBZF-S-F3-5cm.pcd' \
  -F 'moving_pcd=@site.pcd' \
  -F 'options={"async":true,"voxel_size_m":0.05}' \
  "$BASE_URL/api/point-cloud-registration/v1/align"
```

默认同步返回 JSON。异步返回 HTTP 202、job_id 和 poll。每隔 1 至 2 秒 GET 返回的 poll，路径形式为 /api/point-cloud-registration/v1/jobs/{id}。running 表示处理中，failed 表示失败。完成后 GET 各 files 字段中的相对路径，路径形式为 /api/point-cloud-registration/v1/jobs/{id}/files/{name}。地址前加 BASE_URL 并使用相同鉴权。

| 返回项 | 含义 |
|---|---|
| accepted | 通过当前阈值，可读 aligned_pose |
| needs_review | 只提供 candidate_pose，aligned_pose 为 null。所有点云均基于候选位姿 |
| no_match | 不提供位姿和文件 |
| aligned.pcd | 变换后的现场点云，保留强度字段（如有） |
| overlay.pcd | 参考蓝色、现场橙色，XYZ 和 packed RGB |
| deviation.pcd | 现场点到最近 BIM 采样点的距离，绿色 ≤5 cm，黄色 ≤15 cm，红色 >15 cm |

文件仅临时保存，保留最近 max(6, PCD_WORKERS) 个已完成任务，最长 15 分钟，重启丢失。运行中任务不参与淘汰。同步排队默认最多 10 秒，异步最多 120 秒。队列满或排队超时对应 429，任务超时 150 秒。网关和服务的上传大小限制须同时调整。任务过期或身份不符返回 404。同步非法输入返回 400 或 422。下载需要客户端主动保存。

## 快速返回位姿与缓存

不传新参数时，原有同步请求和异步任务都在文件生成后报告最终结果。以下选项放入表单的 options JSON。

| 设置 | 行为 |
|---|---|
| {"pose_only":true} | 完成相同的误差校验与复核判断，不生成点云文件，files_status 为 none |
| {"defer_files":true} | 完成位姿和校验后先返回 JSON，读取 poll 获取文件生成状态 |
| {"async":true,"defer_files":true} | 先返回 202，再通过 poll 获取位姿和文件状态 |
| {"output":{"deviation_pcd":false}} | 按原接口跳过指定输出，可与 defer_files 一起使用 |

pose_only 优先于 defer_files。文件状态 pending 表示位姿已可查看，文件仍在生成，应继续轮询。ready 提供 files 下载链接，none 没有文件，failed 表示生成失败。无匹配时不生成点云。提前返回不会释放求解槽，任务完成前的新请求可能返回 429。仅返回位姿仍需上传两份 PCD、求解并完成全量误差验证，不降低复核标准。

响应新增 reference_cache（miss、hit、off）、pose_ms 与 solver_ms。pose_ms 从 Rust 发送任务到读取校验报告，solver_ms 包含写文件，不含上传、排队、客户端轮询与文件下载。提前返回时 solver_ms 在任务完成后可查。

每个槽首次执行任务时启动一个常驻 C++ 进程，分别缓存最近一份参考文件。每次按文件字节比较，命中后复用参考点云、楼层参数、投影频谱、体素金字塔和精确 KD 树。改变参考点云、服务重启或求解进程超时退出后需要重建。体素分辨率、参考构件权重或楼板遮罩变化会使部分缓存失效，reference_cache 仅指参考文件命中。两份上传文件仍然必填。缓存不单独提供数据读取接口，常驻内存中保留最近参考数据直到替换或进程退出。

连续列索引单层辅助数组上限 128 MiB，超过预算或过高的网格回退到稀疏哈希。多候选并行与少候选的点级并行分开调度，分块按原次序累加。x86-64 支持 AVX2 时启用 KD 树叶节点距离向量化，其他 CPU 回退标量路径。排查差异时可在容器环境中设置 PCD_DISABLE_SIMD=1、PCD_SPARSE_ONLY=1、PCD_DISABLE_CACHE=1。开关按变量存在生效，恢复默认请移除变量。

## 参数和方法

```json
{
  "async": true,
  "mode": "auto",
  "gravity_aligned": true,
  "partial_overlap": true,
  "coarse_method": "fft_2d",
  "fine_method": "vgicp",
  "voxel_size_m": 0.05,
  "inlier_distance_m": 0.15,
  "structure_weights": {
    "vertical": 1.0,
    "horizontal": 0.2,
    "column": 1.0,
    "interior_wall": 0.9,
    "exterior_wall": 0.3,
    "floor": 0.6
  },
  "output": {"aligned_pcd": true, "overlay_pcd": true, "deviation_pcd": true}
}
```

仅支持上述配准模式，允许局部重叠。按高度峰估算楼层，按点序每五点抽出一点不参与 FFT 和迭代，楼层高度估计使用全部点。中部结构投影以中位位置为中心截取 26.8 m 半径，网格 18 cm，每 2° 计算频域互相关，取多个不同局部极值。若参考顶部存在两层密集平面且层高吻合，则先对齐板底。三维阶段使用自实现的体素协方差广义 ICP，采用相邻体素、鲁棒降权、多分辨率和六自由度优化。PCD_THREADS 默认 8。

voxel_size_m 支持 0.035 至 0.15，inlier_distance_m 支持 0.05 至 0.25。权重取 (0,5]。默认 vertical=1、horizontal=0.2，其余乘数均为 1。示例开启了额外构件降权。构件分类是几何近似，按中部截面孤立连通域估计柱，以到顶板投影边缘的距离区分内外墙，根据底部高度识别地面。缺楼板、隔墙、临时设施和非单层场景可能误判，不是 BIM 构件语义标签。

metrics 是从移动点到原始参考采样点的单向距离。all 为所有有效现场点，middle_band、beam_band、ceiling_band、floor_band 是按高度近似的统计，held_out_middle_band 是留出的中部点。inlier_rmse_m 和 inlier_p95_m 仅统计门限内点，rmse_m 和 p95_m 包括离群点。没有测量控制点时不能据此声明绝对定位精度或施工误差。默认留出中部匹配率低于 35%、全量低于 45%、多解或支持区域不足会触发复核，详细规则见 solver/report.hpp。

## 开发验证

在 Debian 安装 Dockerfile 中 cppdeps 的开发依赖。在 solver 下运行 sh build.sh，执行 ./register3d reference.pcd moving.pcd 已存在的空输出目录 [options.json]。每次使用独立输出目录，避免误读上次结果。

在服务根目录运行 python3 tests/known.py ./solver/register3d reference.pcd 做已知刚体变换和无结构平面测试。使用 F3 原始样本，设置 REG_HOST 和 OBV_ACCESS_TOKEN 后运行 python3 tests/api.py reference.pcd site.pcd 验证异步 API 和文件。可设 OTHER_USER 为另一位用户的有效测试令牌检查越权隔离。tests/preview.py 和 viewer.html 仅用于本次 F3 样本的离线可视化。

优化回归测试使用 python3 tests/worker.py ./solver/register3d reference.pcd site.pcd baseline_dir。baseline_dir 需要包含原版 result.json 和三份 PCD。重启隔离测试实例后，运行 python3 tests/modes.py reference.pcd site.pcd 验证首次请求、缓存、仅位姿与延迟生成。环境变量与 tests/api.py 相同。

并发回归使用隔离环境中的 F3 点云对。为每组配置重建服务后设置 REG_HOST、OBV_ACCESS_TOKEN、PCD_WORKERS、PCD_THREADS。Linux cgroup v2 环境可将 REG_CGROUP 指向当前配准容器的 cgroup 目录，记录 memory.peak、memory.events 和实际求解进程数。执行 `python3 tests/load.py reference.pcd site.pcd results`。每组先并发冷启动一次，再持续运行 REG_REQUESTS 个热请求（默认 12）。比较时各组共用同一 results 目录，脚本断言位姿、候选、误差和复核状态一致。仅在隔离测试环境执行，批量请求会挤出此前的临时结果。

多任务与超额请求测试使用 `python3 tests/pool.py reference.pcd site.pcd`，沿用上述环境变量。它并行提交一整批异步作业，检查额外请求被限流、所有槽归还及同一批文件都能下载。不要在运行生产任务时执行。
