<!-- 1.0.0 -->
## 三维点云偏差分析

使用同一项目中的两个 ready 点云 UUID。参考为 BIM 采样面，现场为已通过配准复核的现场点云。XYZ 为同一局部米制坐标，浮点 32 位，ASCII 或小端二进制 PCD，每份最多 128 MiB、300 万点。请替换示例的三个 UUID。可用 tests/verify_deviation.py 生成合成样本并验证全流程。

提交需要项目负责人或编辑权限。固定异步，返回 202 后按 data.poll 用原身份查询。任务进度为阶段刻度，SUCCEEDED 后读取 data.results。任务记录保留至多 1 小时、256 条，重启丢失。文件中心成果持久保存。查询 data.results.files 和 report_file_id，使用同源 GET /api/v1/files/{文件 UUID}/content 下载。

参数 min_mm 和 max_mm 为无符号距离闭区间。radius_m 是连通半径，min_points 是最小簇大小，max_clusters 限制独立导出数量。热力图从蓝到红，超过 heat_max_mm 仍保留原始数值。footprint_m 是简单 XY 多边形，z_range_m 是高程范围。边界两侧 buffer_m 内单独复核。没有边界时不裁剪。

selected 包含噪声。cluster_count 为全部合格簇数，clusters 只列独立导出的簇。centroid_m、min_m 和 max_m 分别是质心和包围盒角点。mean_mm、max_mm 是簇平均和最大距离。空集合不生成 PCD。采样偏差无法直接判断爆模、构件缺失或障碍物性质。

401 请重新登录，403 检查项目写权限，404 检查归属、文件和任务期限，409 等待文件就绪或检查配额。429 请退避。若 FAILED，检查 PCD 格式、建筑轮廓是否自交和坐标范围。
