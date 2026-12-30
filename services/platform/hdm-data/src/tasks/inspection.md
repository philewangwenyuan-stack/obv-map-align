### 点云偏差分析 2.0.0

使用项目内已配准、米制、Z 向上的两份 PCD。version 显式指定 2.0.0，aligned_in_metres 为 true。inputs 中 reference_file_id、aligned_file_id 分别为 BIM 参考和现场文件。可用 dataset_versions 的同名槽位替换。省略版本继续按 1.0.0 无符号距离执行。

inputs.bim_file_id 引用同项目 JSON 文件（最多 1 MiB），内容示例

```json
{"faces":[{"component_id":"Wall-01","kind":"wall","center_m":[0,0,1.5],"normal":[1,0,0],"axis_u":[0,1,0],"size_m":[4,3]}]}
```

也可改用 parameters.inspection.faces 内联面数组。二选一。每批 1 至 256 个有向矩形面，构件 ID 为 1 至 96 位 ASCII 字母、数字或 _ . : $ -。kind 支持 wall、floor、other。center_m 为中心，normal 为指向被测空间的正法向，axis_u 为正交宽度方向，size_m 为沿 U 和 normal × U 的宽高（米）。楼板朝上。洞口需拆面。每份云最多 128 MiB、300 万点，面数乘以参考和内部点数之和最多 1.2 亿。

parameters 沿用 min_mm、max_mm（绝对值闭区间，默认 50 到 500）、radius_m（0.1）、min_points（20）、max_clusters（8，最多 32）、heat_max_mm（150）及原有裁剪参数。必填 inspection 对象中的选项如下。

| 字段 | 含义及默认值 |
|---|---|
| direction | both 正负、positive 凸出、negative 凹陷，仅过滤提取与聚类 |
| support_m | 投影处参考采样支持半径，默认 0.1 米，范围 0.001 至 2 |
| reach_m | 最大关联距离，默认 1 米，范围 0.001 至 10 |
| ambiguity_mm | 最近两面绝对距离差不超过该值则不关联，默认 1，范围 0 至 100 |
| cell_m | 面积积分网格边长，默认 0.05 米，范围 0.001 至 1 |
| tolerance_mm | 合格点绝对偏差上限，默认 10 |
| fit_band_mm | 参与平面拟合的绝对偏差上限，默认 30，不小于 tolerance_mm |
| flatness_mm | 平整度筛查上限，默认 8 |
| verticality_mm_per_m | 垂直度上限，默认每米 5 毫米 |
| obstacle_mm | 障碍物候选最小正向高度，默认 150，大于 tolerance_mm |

最后五项范围均为 0.001 至 10000。阈值为可配置筛查参数，需结合项目校准。提交时设置 Idempotency-Key，轮询 data.poll 至 SUCCEEDED，取 /results 后通过文件中心下载。参数或面几何错误查看 400 或 422，超限 413。

statistics 含点数、平均有符号偏差、MAE、RMSE、绝对偏差 P95/P99、绝对最大值、合格点数和比例。仅以成功关联的内部点为分母，未关联点见 unassociated.pcd。faces 按面输出构件标识、统计和拟合平面。flatness_mm 为拟合带内残差峰谷差，verticality_mm_per_m 为墙面倾斜量。缺少有效支撑返回 null。clusters 为已导出的簇，含构件、质心、包围盒、投影面积及有符号和绝对积分体积。classification 为几何规则候选，需复核遮挡、配准误差和施工阶段。不可自动判定工程验收、真实物体体积或通行安全。
