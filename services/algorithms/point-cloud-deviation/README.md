# 三维点云偏差分析 · point-cloud-deviation

## 2.0.0 有向设计面检测

只通过持久任务中心提交。数字平台 JWT 与 Idempotency-Key 必填，文件和请求体约束见[接入指南](../../../docs/tasks-v2.md)。[BIM JSON 格式及参数](../../platform/hdm-data/src/tasks/inspection.md)随 `/api/v2/openapi.json` 发布。BIM 文件是从设计模型导出的有向矩形面清单，不直接读取 IFC 或 RVT。没有 BIM 时可用经复核的测量基准面填入 inspection.faces，省去 bim_file_id。

`POST /api/v2/tasks` 示例，替换项目和文件 ID。

```json
{
  "project_id":"10000000-0000-4000-8000-000000000001",
  "algorithm":"point-cloud-deviation",
  "version":"2.0.0",
  "aligned_in_metres":true,
  "inputs":{
    "reference_file_id":"10000000-0000-4000-8000-000000000002",
    "aligned_file_id":"10000000-0000-4000-8000-000000000003",
    "bim_file_id":"10000000-0000-4000-8000-000000000004"
  },
  "parameters":{
    "min_mm":10,"max_mm":500,"min_points":20,"radius_m":0.1,
    "inspection":{"tolerance_mm":10,"cell_m":0.05,"direction":"both"}
  }
}
```

按 data.poll 查询，成功后 GET 该路径加 /results。报告和 PCD 仍按文件 ID 从同项目下载。任务 quality_status 为 NEEDS_REVIEW。原始点云不改动。

| 输出 | 判读 |
|---|---|
| measured、unassociated | 内部点按是否有唯一受支持的设计面分开。未关联点另存 unassociated.pcd。无可靠点时 statistics 为 null |
| heatmap.pcd | deviation_mm 为有符号距离，正红负蓝，零为白。face_index 从 0 开始，对应报告 faces 顺序，保留可选 intensity |
| statistics | mean_signed_mm、mae_mm、rmse_mm、p95_abs_mm、p99_abs_mm、max_abs_mm。point_pass_rate 为绝对偏差不超过 tolerance_mm 的点数比例，0 至 1，不按面积加权 |
| faces | 每个设计面记录 component_id、statistics、fit_points 和 plane。同一构件可提供多个面。以 plane.normal、flatness_mm、flatness_pass、verticality_mm_per_m、verticality_pass 复核 |
| clusters | 每个已导出簇含 component_id、face_index、质心、包围盒及统计。mean_mm 有符号，max_mm 为最大绝对值。完整簇数见 cluster_count |
| projected_area_m2、signed_volume_m3、volume_m3 | 面局部网格去重投影面积，边缘格按面边界截短。对各占用格的平均有符号高度乘格面积求和及取绝对值，不等同于封闭实体体积或实际曲面面积 |

法向距离使用现场点减设计面中心后与单位法向点乘。参考点需在设计面上，允许的离面误差为 5 mm 和一半支撑半径中的较小值。投影处需有半径内的参考样本。按绝对距离取最近面，歧义点另存。分位数使用最近秩。按面、正负号独立聚类，筛选区间和 direction 仅改变选点与聚类，不改变整体统计。面积和体积对采样间距及网格大小敏感，建议按现场点间距标定。

平整度为拟合带内沿设计法向做最小二乘拟合后，点到拟合平面的法向残差峰谷差。少于 6 个点、分布退化时 plane 为 null。墙面高度覆盖不足 0.2 m 或倾角退化时不输出垂直度判定。拟合带之外的大突起仍计入偏差统计。全局拟合不能代替项目指定靠尺长度与测线的测量。

几何候选规则使用网格平均高度。负向超过容差为 recess_candidate。正向识别要求面上至少 6 个容差内点且该簇点数小于该面一半。至少两格且达到 obstacle_mm 为 obstacle_candidate。墙面至少三格、高度超过容差且小于 obstacle_mm 为 formwork_bulge_candidate。其余为 unclassified。构件 ID 来自输入，实际成因需结合遮挡、配准和现场情况复核。

[内核确定性样例](tests/inspection.py) · [实际接口验收](../../../tests/verify_inspection.py)

## 1.0.0 最近采样点距离

比较同一局部坐标系下的参考点云和已对齐的现场点云。按距离筛选、按三维邻近关系聚类，再把热力图、独立点云和报告存回同一项目。原始文件不改动。

## 输入与适用范围

- 在[文件中心](../../../docs/file-center.md)上传两份 PCD，均须为 ready，提交者需要项目 owner 或 editor 权限。坐标单位为米，局部 XYZ 绝对值小于 100000，支持 ASCII 和小端 binary，XYZ 必须声明为 float32，可保留 float32 intensity。每份不超过 128 MiB、300 万点。不支持 binary_compressed、LAS 或 LAZ。
- 先完成配准并复核位姿。本服务不会估算位姿。不要直接使用 needs_review 的候选点云。aligned_in_metres 是调用方确认，服务无法自行证明两份文件确实同坐标系。
- KD 树计算每个有效现场点到最近参考采样点的三维欧氏距离。单位为毫米，方向从现场到参考，距离无正负。BIM 采样稀疏、漏扫、玻璃反射、场景变化和配准误差都会改变结果。不能据此判定混凝土爆模、通行安全或验收合格。

## 提交和取回结果

使用数字平台 Bearer JWT。可在 Scalar 的 `/docs/point-cloud-deviation` 查看独立接口。统一入口为 `POST /api/v1/algorithms/point-cloud-deviation/tasks`，也可在 `POST /api/v1/tasks` 请求上增加 `X-HDM-Algorithm: point-cloud-deviation`。独立入口为 `POST /api/point-cloud-deviation/v1/analyze`。请求体为 JSON，示例中的三个 UUID 需换成项目和文件中心实际 ID。

```json
{
  "algorithm": "point-cloud-deviation",
  "project_id": "10000000-0000-4000-8000-000000000001",
  "reference_file_id": "10000000-0000-4000-8000-000000000002",
  "aligned_file_id": "10000000-0000-4000-8000-000000000003",
  "aligned_in_metres": true,
  "parameters": {
    "min_mm": 80,
    "max_mm": 250,
    "radius_m": 0.011,
    "min_points": 3,
    "max_clusters": 4,
    "heat_max_mm": 300,
    "footprint_m": [[0,0],[2,0],[2,2],[0,2]],
    "z_range_m": [0,3],
    "buffer_m": 0.05
  }
}
```

参数为[合成验收样本](tests/fixture.py)的演示值。实际项目要使用自身的建筑轮廓、标高和检测阈值。

| 参数 | 默认值 | 范围及含义 |
|---|---|---|
| min_mm、max_mm | 50、500 | 0 ≤ 下限 ≤ 上限 ≤ 10⁹。闭区间，包含小簇和孤立点 |
| radius_m | 0.10 | 0.001～100，三维连通半径。通过邻居链可形成长簇 |
| min_points | 20 | 1～3000000，小于此值的簇归入噪声 |
| max_clusters | 8 | 0～32，按点数降序导出的独立簇上限。超过部分仍在 selected 中 |
| heat_max_mm | 150 | 0.001～10⁹，蓝、青、绿、黄、红渐变的饱和值。距离标量不截断 |
| footprint_m | 空 | 简单、不自交、可凹的 XY 多边形，3～256 顶点，允许首尾闭合，不支持内洞 |
| z_range_m | 省略 | 下界、上界，单位米，下界须小于上界 |
| buffer_m | 0.10 | 0～100，建筑轮廓与上下界两侧的复核宽度 |

固定异步，返回 HTTP 202。按 `data.poll` 查询，或在其后增加 `/progress`。轮询间隔建议 1～3 秒。状态包括 QUEUED、RUNNING、SUCCEEDED、FAILED、CANCELLED。仅成功后使用 `GET /api/v1/tasks/{id}/results`。可向同一任务路径追加 `/cancel` 或 `/retry` 并 POST。DELETE 仅清理已结束任务的内存记录，不删除文件中心成果。重试看原文件 ID 和当前权限，生成新任务和新文件。当前通用任务列表不会合并扩展实例的任务，务必保存 poll、任务 ID 及报告 ID。

## 输出和建图

| 名称 | 用途 |
|---|---|
| interior.pcd | 启用裁剪后明确位于内部的点。仍可能包含材料、设备和人员 |
| boundary.pcd | 靠近外墙或标高边界的点，单独复核 |
| outside.pcd | 超出边界及缓冲带的点，可供室外场景或后续复核 |
| heatmap.pcd | 内部点及 deviation_mm、packed RGB。未裁剪时覆盖全部有效点 |
| selected.pcd | 内部距离位于指定区间的全部点 |
| noise.pcd | 入选但未达到最小簇规模的点 |
| cluster_N.pcd | 每个导出簇的原始现场坐标和可选强度 |
| report.json | 任务、输入、参数、版本、点数、簇规模、质心、轴对齐包围盒、均值、最大距离、PCD 文件 ID |

空集合不写文件。结果中 files 为名称到文件 UUID 的映射，report_file_id 为报告 UUID。按 `GET /api/v1/files/{文件 UUID}/content` 下载。校验 valid = inside + boundary + outside。skipped 表示忽略的非有限现场点。cluster_count 统计所有合格簇，clusters 仅列独立导出的簇。文件与任务的访问权限分别受项目和提交者约束。

建图时按楼层提供 BIM 外轮廓和高程。没有轮廓时不猜测平面边界，没有高程范围时不按楼层过滤。先核对外墙面、门窗、阳台和连廊附近的边界带，再决定哪些点并入静态定位地图。边界带和外部点不参加内部偏差聚类。检查外墙鼓包时应使用单独的外墙区域扩大分析范围或关闭裁剪，避免把目标剔除。多栋建筑、中庭、挑檐等需分区处理。始终保留原始场景用于动态障碍分析。

## 验收与运行边界

[独立内核测试](tests/kernel.py)覆盖穷举距离比对、非法轮廓、PCD 格式及聚类。[端到端测试](../../../tests/verify_deviation.py)使用两个独立 JWT 身份和临时项目，验证文件、权限、任务生命周期和摘要，最后仅清理测试项目。

一份任务使用一个 C++20 Worker。最多并发 1 个，另有 3 个排队名额。计算受 Redis 准入和 153 秒运行超时约束，含传输和排队的总等待上限为 30 分钟。任务内存记录至多 256 条，结束后最多保留 1 小时。重启后不能续算。成果分文件写入，不保证整组原子发布。失败或取消后尝试清理已登记的输出，断电或权限变化时应按任务前缀核查残留。大文件中心上限不代表本引擎处理规模。

400 检查阈值及单位确认，401 重新登录，403 检查写权限，404 核对归属与任务期限，409 检查就绪状态、配额或任务状态，413 检查单文件上限，422 检查 PCD 或轮廓，429 等待资源。异步失败时读取 error.status 和 error.message。
