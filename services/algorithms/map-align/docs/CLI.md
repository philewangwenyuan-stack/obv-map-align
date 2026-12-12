# 命令行使用说明

以下命令从服务目录 services/algorithms/map-align运行。编译步骤见 [项目说明](../README.md#本地构建)。

设置环境变量 `OBV_SOLVER_THREADS` 可控制 `align` 的运行期并行线程，范围 1–64。本地未设置时取 OpenCV 报告的可用 CPU 数，上限 8。设为 1 可复现串行粗搜，Compose 默认设置为 8。

## 已知 SLAM 开机坐标

```sh
./build/obv-map-align place --pgm moving.pgm --yaml moving.yaml \
  --slam-obv 100 200 0 --json placement.json
```

`--slam-obv` 是 SLAM 原点在 OBV 下的 X、Y 和 SLAM 的 X 轴方向。位置用米，角度用弧度，正角为逆时针。若 SLAM 原点定义为雷达开机点，传入该点的 OBV 位姿。返回栅格左下角位姿及四角 OBV 坐标。

## 匹配到固定参考图

```sh
./build/obv-map-align align \
  --reference-pgm reference.pgm --reference-yaml reference.yaml \
  --moving-pgm moving.pgm --moving-yaml moving.yaml \
  --reference-grid-obv 0 0 0 --moving-grid-obv 0 0 0 \
  --json result.json --overlay overlay.png
```

- `--reference-grid-obv` 指定参考栅格左下角的 OBV 位姿。也可用 `--reference-slam-obv` 指定参考 SLAM 原点位姿，由程序组合 YAML 的原点。
- `--moving-grid-obv` 指定移动图当前左下角的 OBV 位姿。若手头是移动图的 SLAM 原点位姿，可改传 `--moving-slam-obv`。省略时仍可全局搜索位姿，增量字段为 `null`。
- `dx_m,dy_m` 是左下角在 OBV 轴上的位置差，`dyaw_rad` 是绕栅格左下角的角度差。叠加图以参考栅格轴和米制比例显示候选，蓝色是参考墙，红色是移动墙，蓝绿色是落入同一显示像素的墙。

## 配准配置和对应点

使用 `--config config/alignment.yaml` 读取项目中的示例配置。通过 `mode` 切换：

| 模式 | 求解输入及权重 |
|---|---|
| `auto` | 默认。参考图实际面积至少为移动图 4 倍时使用局部匹配，否则使用内墙加权。 |
| `partial_overlap` | 全局查找候选局部区域，再使用原分辨率墙线距离和空闲区精调，在候选区域内独立验收。 |
| `equal_walls` | 全图占据墙线等权。 |
| `interior_weighted` | 低分辨率全墙粗搜，精配准使用 `interior_weight` 和 `all_walls_weight` 的比值。 |
| `landmarks` | 仅用角色为 `fit` 的对应点做加权刚体最小二乘。每对点的权重是结构类别权重乘以可选的 `weight`。 |

`landmarks.pairs` 由使用者提供同名柱心和内墙角。坐标是各自原始 PGM 从左上角数起的零基 `[列, 行]`，整数表示像素中心，可填写小数。角色为 `validation` 的点只用于验收，拟合权重为零。验收要求至少三对有二维分布的拟合点、至少两对验证点，以及拟合 RMSE 和验证点最大误差在配置范围内。JSON 的点误差向量采用参考栅格轴，单位为米。点模式中的外墙和其他像素只用于绘制叠加图；图中圆圈是参考点，十字是变换后的移动点。

未传配置时默认自动选择。改用其他地图且仍使用 `landmarks` 时，需要更新示例中的对应点。两个旧命令行参数仍可用，`--wall-tolerance` 覆盖墙线容差，`--equal-wall-weights` 选择全墙等权模式。

## 墙线模式的验收

粗配准用低分辨率距离场做全墙线搜索。精配准根据已观测区域估计外轮廓，把距轮廓至少 0.55 m 的占据像素作为内部结构。内部结构足够时，精配准目标由 **85% 的双向内部结构评分和 15% 的双向全墙评分**组成。内部结构不足时回退到全墙评分。传入 `--equal-wall-weights` 可复跑原有全墙评分，JSON 中仍会给出可用的内部结构指标，便于对比。

默认以 10 cm 计为墙线匹配，也可通过 `--wall-tolerance` 设置。全图验收要求双方已观测区域覆盖率均达到 25%，双方墙线可评估比例均达到 35%，可评估墙线匹配率均达到 65%，占据与空闲冲突率不超过 20%，匹配点覆盖至少 4 个 2 m 方格，且最佳与独立次优候选的精配准得分差至少 0.04（存在次优候选时）。采用内部加权时，还要求双向内部墙线可评估比例均达到 35%，可评估内部墙线匹配率达到 65%，内部匹配覆盖至少 4 个 2 m 方格。两种目标的原始得分口径不同，对比时应看墙线匹配率、覆盖率和冲突率。默认门槛在部署前应使用现场标注地图标定。

| 退出码 | 状态 | 输出 |
|---|---|---|
| 0 | `placed` / `accepted` | 放置位姿，或通过验收的匹配位姿和增量。 |
| 2 | `needs_review` | 候选位姿、候选增量、叠加图和复核原因。正式发布字段为 `null`。 |
| 3 | `no_match` | 结构不足时生成结果报告和参考图预览。 |
| 1 | 输入或运行错误 | 错误信息写入标准错误。 |

## 本机复跑附件

在 PowerShell 中运行。以切片图左下角为 OBV 零点，移动图初始左下角也放在 OBV 零点，两张图初始轴向都与 OBV 一致。如果 OBV 里已有移动图的摆放位姿，将 `--moving-grid-obv` 的三个值替换为实测值。复跑文件名带 `.rerun`，便于保留本次验收结果。

```powershell
$bin = '/mnt/e/CODE/view/obv-algorithm-platform/services/algorithms/map-align/build/obv-map-align'
$out = '/mnt/e/CODE/view/outputs/obv-map-align'
$downloads = '/mnt/c/Users/phil/Downloads'
$config = '/mnt/e/CODE/view/obv-algorithm-platform/services/algorithms/map-align/config/alignment.yaml'
wsl -d Ubuntu-20.04 --exec $bin align `
  --reference-pgm "$out/inputs/slice-z13.15.pgm" --reference-yaml "$out/inputs/slice-z13.15.yaml" `
  --moving-pgm "$downloads/09b87423-c1f6-c9bf-1542-3a2541845ca8.pgm" `
  --moving-yaml "$downloads/b6c89405-44da-a010-7cb2-3a2541845da2.yaml" `
  --reference-grid-obv 0 0 0 --moving-grid-obv 0 0 0 --config $config `
  --json "$out/result.rerun.json" --overlay "$out/overlay.rerun.png"
```
