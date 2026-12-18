# HDM算法平台 · 地图服务 HTTP API

机器可读定义见 [OpenAPI 3.1](openapi.yaml)。可将该文件导入 Swagger Editor 或接口客户端。服务默认地址为 `http://127.0.0.1:8765`。v1 接收 JSON，v2 接收 multipart/form-data。结果均为 JSON。

## APISIX 网关和鉴权

[平台部署与新旧路径](../../../../README.md) · [限流、密钥轮换和审计](../../../../docs/operations.md)

平台地址为 `http://127.0.0.1:8765/api/map-align`，兼容地址为 `http://127.0.0.1:8765`。下文的 /v1/place、/v1/align、/v2/align 和 /health 均可相对以上两个地址调用。POST 请求默认携带 X-API-Key，启用 [数字平台 JWT](../../../../docs/digital-jwt.md) 后也可单独发送 Authorization Bearer Token，健康检查免认证。使用请求头传密钥。调用 Postman 时填写 Header，勿在 URL 中追加参数。通过响应头 X-Request-ID 关联访问审计。

网关鉴权失败返回 401，调用方无算法权限返回 403，超出并发或速率限制返回 429。网关错误体可能包含 message 或 error_msg，服务错误体使用 error。业务成功响应及位姿单位与原接口一致。

- [统一调度与异步 API](../../../../docs/algorithm-runtime.md) 支持 Prefer 请求头。`OBV_WORKERS` 未设置时按 YAML 预热 1 个、最多 2 个，范围 1–16。额外进程空闲 300 秒后释放。每个进程使用 `OBV_SOLVER_THREADS` 个求解线程（默认 8，范围 1–64）。任务求解超时 120 秒，故障进程由后续请求替换。根据 CPU、内存和临时文件空间配置并发数。
- `OBV_REFERENCE_CACHE=true` 时，每个 Worker 缓存最近一张参考栅格，局部匹配还复用墙点、距离场和空闲区。按 PGM 文件名、PGM 和 YAML 原始内容的 SHA-256 识别，各次请求的位姿和算法配置单独应用。两个版本都需发送完整地图。响应头 `X-OBV-Reference-Cache` 为 hit、miss 或 off。切换地图、重启或设置 false 可清空或关闭缓存。多 Worker 时同图首次分配到不同进程会分别加载。

## 二进制上传

Postman 选择 POST /v2/align，使用 X-API-Key 或已启用的 Bearer Token，Body 选择 form-data。前四项选 File，options 选 Text 并粘贴下例 JSON，config_yaml 为可选文件或文本。让 Postman 自动生成 Content-Type 和 boundary。

```sh
curl --fail-with-body -H "X-API-Key: $OBV_API_KEY" \
  -F 'reference_pgm=@reference.pgm' -F 'reference_yaml=@reference.yaml' \
  -F 'moving_pgm=@moving.pgm' -F 'moving_yaml=@moving.yaml' \
  -F 'options={"reference_grid_pose_in_obv":{"x_m":3.282978,"y_m":-184.051813,"yaw_rad":0}}' \
  http://127.0.0.1:8765/api/map-align/v2/align -o align-result.json
```

options 支持与 v1 相同的四种参考图和移动图位姿字段。参考图必填一种，移动图可省略。文件名使用 PGM 基名。每个字段仅传一次，文本部分使用 UTF-8，每项最多 256 KiB。上传总计最多 32 MiB，v2 读取请求体限时 30 秒。结果、复核原因和 PNG 格式与 v1 相同。

## 公共协议

- v1 使用 `Content-Type: application/json` 和 UTF-8，POST 需要且只接受一个 `Content-Length`，不接受分块传输。
- 单请求最多 **32 MiB**（含 Base64 开销），单段 YAML 文本最多 **256 KiB**。PGM 支持 **8 位 P2/P5**，单图最多 **2400 万像素**，单边最多 **8192 像素**。
- 每个 Worker 一次执行一项放置或配准请求，健康检查可独立响应。v1 读取请求体的连接空闲超时为 **30 秒**，单次求解超时 **120 秒**。客户端或反向代理的超时应覆盖排队及处理时间。
- 所有位置单位为米。角度输入使用弧度，逆时针为正，输出额外提供角度制字段。像素坐标从原始 PGM 左上角开始，格式为零基 `[列, 行]`。栅格米坐标从左下角开始，X 向右、Y 向上。

### 输入对象

| 对象 | 字段 | 说明 |
|---|---|---|
| 地图 | `pgm_name` | PGM 原文件名，不带目录。 |
| 地图 | `pgm_base64` | 整个 PGM 文件的标准 Base64，不加 Data URL 前缀。 |
| 地图 | `yaml_text` | ROS 地图 YAML 原文。需要 `resolution`、`origin: [x, y, yaw]`、`negate`、`occupied_thresh` 和 `free_thresh`。支持默认或显式 `mode: trinary`。建议带上 `image` 用于核对文件名。 |
| 位姿 | `x_m`、`y_m`、`yaw_rad` | 三个必填数值。位姿表示对象在 OBV 中的位置与朝向。单个数值的绝对值不能超过 10 亿。 |

地图 YAML 的 `origin` 表示 PGM 左下角相对于这张图自己的 SLAM 坐标系的位姿。`image` 用于核对名字，PGM 采用请求中显式上传的内容。如果文件名不同，响应中的 `*_yaml_image_name_mismatch` 为 `true`。

## GET /health

无需请求体。返回 HTTP 200 和 `{"status":"ok"}`，表示 HTTP 进程能响应。

## POST /v1/place

输入必填字段 `map` 和 `slam_origin_in_obv`。后者表示 **SLAM 坐标系原点**在 OBV 中的位姿。如果 SLAM 原点就是雷达开机点，传入该点的位置及 SLAM X 轴在 OBV 中的朝向。

```json
{
  "map": {
    "pgm_name": "map.pgm",
    "pgm_base64": "<整个 PGM 文件的 Base64>",
    "yaml_text": "image: map.pgm\nresolution: 0.05\norigin: [-39.65, -28.30, 0]\nnegate: 0\noccupied_thresh: 0.65\nfree_thresh: 0.196\n"
  },
  "slam_origin_in_obv": {"x_m": 100, "y_m": 200, "yaw_rad": 0}
}
```

HTTP 200 响应字段：

| 字段 | 含义 |
|---|---|
| `status` | 固定为 `placed`。 |
| `grid_pose_in_obv` | 栅格左下角在 OBV 中的位置和朝向。上述示例为 `(60.35, 171.70, 0°)`。 |
| `slam_origin_in_obv` | 输入的 SLAM 原点位姿，增加 `yaw_deg`。 |
| `yaml_image_name_mismatch` | YAML 的 `image` basename 与上传文件名是否不同。 |
| `corners_in_obv_m` | 四个 `[x, y]` 点，依次为栅格自身的左下、右下、右上、左上，值为 OBV 坐标。 |

## POST /v1/align

| 字段 | 是否必填 | 含义 |
|---|---|---|
| `reference`、`moving` | 是 | 参考图和移动图，各为一个地图输入对象。 |
| `reference_grid_pose_in_obv` 或 `reference_slam_origin_in_obv` | 二选一 | 参考图的栅格左下角位姿，或参考图的 SLAM 原点位姿。 |
| `moving_grid_pose_in_obv` 或 `moving_slam_origin_in_obv` | 至多一个 | 移动图的当前位姿，用于计算增量。在墙线模式下也提供一个配准初值。省略时仍能求绝对位姿，增量字段为 `null`。 |
| `config_yaml` | 否 | 配准配置文件的原文。省略时自动选择。参见带注释的 [alignment.yaml](../config/alignment.yaml)。 |

如果参考图 YAML 的 `origin` 已经以 OBV 为父坐标系，把它直接填进 `reference_grid_pose_in_obv`。例如 `origin: [3.282978, -184.051813, 0.0]` 对应 `{"x_m":3.282978,"y_m":-184.051813,"yaw_rad":0.0}`。同时上传原始参考 PGM/YAML 和原始移动 PGM/YAML 即可，自动模式无需先裁图，也无需传移动图初值。

在配置 YAML 中用 `mode` 选择算法：

| 模式 | 配置和数据 |
|---|---|
| `auto` | 默认。参考栅格的实际面积达到移动图的 4 倍时选 `partial_overlap`，其余情况选 `interior_weighted`。响应的 `mode` 是实际运行的模式。 |
| `partial_overlap` | 在整张参考图上搜索旋转和平移，同时比较移动图的墙线与空闲区。用原分辨率精调，在候选范围附近截取参考区域做双向验收。可用 `wall_tolerance_m` 设置墙线匹配距离。 |
| `equal_walls` | 全墙线等权。用 `wall_tolerance_m` 设置墙线匹配距离。 |
| `interior_weighted` | 精配准按 `interior_weighted.interior_weight` 和 `all_walls_weight` 的比例给内墙与全墙评分，默认 85:15。 |
| `landmarks` | 只用 `landmarks.pairs` 中角色为 `fit` 的同名柱心和内墙角。拟合权重为结构类型权重 × 单点权重。角色为 `validation` 的点只验收。门槛见 `landmarks.acceptance`。 |

### 配准响应

| 字段 | 客户端如何使用 |
|---|---|
| `status` | `accepted` 可应用；`needs_review` 只预览候选；`no_match` 无可用匹配。三种均返回 HTTP 200。 |
| `mode`、`wall_tolerance_m`、`interior_objective_weight` | 本次使用的模式、墙线容差和实际内部目标权重。回退到全墙或使用对应点模式时，内部目标权重为 0。 |
| `reference_grid_pose_in_obv`、`moving_initial_grid_pose_in_obv` | 参考栅格左下角位姿和移动栅格的初始左下角位姿。未传初值时后者为 `null`。 |
| `aligned_grid_pose_in_obv`、`correction_in_obv` | 正式放置位姿和增量。复核或无匹配时均为 `null`。没有初值时增量为 `null`。 |
| `aligned_image_center_in_obv`、`candidate_image_center_in_obv` | 移动图几何中心在 OBV 中的位置与朝向。通过验收后填前者，候选可用时填后者。沿图片自己的 X/Y 轴取半幅宽、半幅高，经旋转后加到左下角即可得到中心。 |
| `candidate_grid_pose_in_obv`、`candidate_correction_in_obv` | 求出的候选放置位姿和相对初值的增量。无候选或无初值时相应字段为 `null`。 |
| `candidate_slam_origin_in_obv` | 根据候选栅格位姿反推的移动图 SLAM 原点位姿，需继承候选的复核状态。 |
| `reference_yaml_image_name_mismatch`、`moving_yaml_image_name_mismatch` | 两组上传的 PGM 文件名与各自 YAML 的文件名核对结果。 |
| `quality` | 墙线模式的评分和覆盖指标。对应点模式或无候选时为 `null`。 |
| `matched_reference_roi` | 局部模式的参考图裁剪范围，用原始参考图的零基列、从底部起算的零基行和像素宽高表示。内含裁剪区域左下角的 OBV 位姿。其他模式返回 `null`。局部模式的叠加图显示该区域。 |
| `landmark_quality` | 对应点模式的误差统计和逐点残差。墙线模式为 `null`。 |
| `review_reasons` | 字符串数组，列出未通过项。通过时为空数组。 |
| `overlay_png_base64` | PNG 的标准 Base64。直接解码保存为 `.png`。无候选时绘制参考图预览。 |

位姿对象字段为 `x_m, y_m, yaw_rad, yaw_deg`。增量字段为 `dx_m, dy_m, dyaw_rad, dyaw_deg`，表示移动图左下角沿 OBV X/Y 轴分别移动多少，并绕自身左下角旋转多少。直接设置正式位姿与应用正式增量应择一执行。

- **墙线质量**：`moving_wall_match`、`reference_wall_match` 是各自可评估墙像素的匹配比例，`moving_wall_observed`、`reference_wall_observed` 是可评估墙像素占对应图全部墙像素的比例。局部模式的参考侧统计仅使用 `matched_reference_roi`，并额外返回采样空闲点一致率 `moving_free_space_agreement`。另有已观测区域重叠比例 `observed_overlap`、占据与空闲冲突比例 `occupied_free_conflict`、匹配覆盖方格数 `supported_2m_tiles`、最优和独立次优目标评分 `score` / `runner_up_score`。支持内部指标时，`interior` 返回同口径内部匹配率、可评估比例和方格数。不同配准目标的原始评分不可直接比较。
- **对应点质量**：`fit_rmse_m` 是拟合点的非加权 RMSE，`validation_rmse_m` 和 `validation_max_m` 是验证点的 RMSE 和最大误差。门槛随响应返回。每个 `pairs` 项包含点 ID、类型、角色、拟合权重、参考点和变换后的移动点坐标，以及 `dx_m, dy_m, error_m`。这些坐标和残差向量使用**参考栅格的 X/Y 轴**，与 OBV 中的放置增量意义不同。

### 复核原因

| 原因代码 | 含义 |
|---|---|
| `insufficient_wall_pixels` | 占据像素太少，墙线搜索没有候选。 |
| `insufficient_free_space` | 局部模式缺少足够的空闲格来辨别重叠区域。 |
| `low_observed_overlap` | 双方已观测区域的重叠比例过低。 |
| `insufficient_wall_coverage` | 至少一侧可评估的墙线比例过低。 |
| `low_bidirectional_wall_match` | 至少一个方向的墙线匹配率低。 |
| `occupied_free_conflict` | 已观测区域中墙线与空闲区的冲突过多。 |
| `limited_spatial_support` | 匹配墙线覆盖的空间范围不足。 |
| `ambiguous_runner_up` | 独立次优候选和最佳候选得分接近。 |
| `insufficient_interior_agreement` | 内部结构匹配率、可评估比例或覆盖范围不足。 |
| `low_moving_free_space_agreement` | 局部模式中，移动图与目标区域的空闲点一致率低于 55%。 |
| `low_moving_wall_support` | 局部模式中，与参考图墙线吻合的移动图墙点少于总数的 55%。 |
| `insufficient_fit_landmarks` | 拟合点少于两对，未求出候选。 |
| `degenerate_landmark_fit` | 对应点几何无法确定旋转。 |
| `insufficient_landmark_geometry` | 拟合点少于三对或二维分布不足。 |
| `landmark_fit_rmse_exceeded` | 拟合点 RMSE 超过配置门槛。 |
| `landmark_validation_error_exceeded` | 至少一个独立验证点误差超过门槛。 |
| `insufficient_validation_landmarks` | 独立验证点少于两对。 |

## HTTP 错误

求解服务的错误响应为 `{"error":"说明"}`。建议调用方根据 HTTP 状态判断接口是否完成，根据 JSON `status` 判断计算结果能否应用。

| HTTP | 含义 |
|---:|---|
| 400 | JSON、必填字段、位姿、文件名、Base64 或 PGM 头不合法。 |
| 401 | 网关密钥缺失或无效。 |
| 429 | 网关限流或并发已满。 |
| 403 | 调用方没有当前算法权限。 |
| 404 | 未知 GET/POST 路由。 |
| 408 | 读取请求体空闲超时。 |
| 413 | 请求体、地图尺寸或 YAML 超过限制。 |
| 415 | 请求类型与接口版本不匹配。 |
| 422 | C++ 工具拒绝输入，如地图 YAML、配准 YAML 或 PGM 内容无效。 |
| 500 | HTTP 服务或 C++ 求解器异常。 |
| 504 | C++ 求解超过 120 秒。 |

## 调用示例

使用编好 Base64 的 JSON 文件可直接调用：

```sh
curl --fail-with-body -H "X-API-Key: $OBV_API_KEY" -H 'Content-Type: application/json' \
  --data-binary @place-request.json http://127.0.0.1:8765/v1/place
curl --fail-with-body -H "X-API-Key: $OBV_API_KEY" -H 'Content-Type: application/json' \
  --data-binary @align-request.json http://127.0.0.1:8765/v1/align -o align-result.json
jq -r '.overlay_png_base64' align-result.json | base64 -d > overlay.png
```

用原始附件调用并保存叠加图的可复制脚本见 [PowerShell 示例](#从-powershell-发起原始地图配准)。

## 从 PowerShell 发起原始地图配准

服务启动后，在另一个 PowerShell 窗口运行：

```powershell
function Read-ObvMap($pgm, $yaml) {
  return @{
    pgm_name = [IO.Path]::GetFileName($pgm)
    pgm_base64 = [Convert]::ToBase64String([IO.File]::ReadAllBytes($pgm))
    yaml_text = [IO.File]::ReadAllText($yaml)
  }
}
$root = 'E:/CODE/view'
$out = "$root/outputs/obv-map-align"
$download = 'C:/Users/phil/Downloads'
$origin = @{x_m = 0; y_m = 0; yaw_rad = 0}
$request = @{
  reference = Read-ObvMap "$out/inputs/slice-z13.15.pgm" "$out/inputs/slice-z13.15.yaml"
  moving = Read-ObvMap "$download/09b87423-c1f6-c9bf-1542-3a2541845ca8.pgm" "$download/b6c89405-44da-a010-7cb2-3a2541845da2.yaml"
  reference_grid_pose_in_obv = $origin
  moving_grid_pose_in_obv = $origin
  config_yaml = [IO.File]::ReadAllText("$root/obv-algorithm-platform/services/algorithms/map-align/config/alignment.yaml")
}
$body = [Text.Encoding]::UTF8.GetBytes(($request | ConvertTo-Json -Depth 8 -Compress))
$result = Invoke-RestMethod 'http://127.0.0.1:8765/v1/align' -Method Post `
  -Headers @{'X-API-Key' = $env:OBV_API_KEY} -ContentType 'application/json' -Body $body -TimeoutSec 130
$result.status
$result.candidate_grid_pose_in_obv
[IO.File]::WriteAllBytes("$out/overlay.api.png", [Convert]::FromBase64String($result.overlay_png_base64))
```
