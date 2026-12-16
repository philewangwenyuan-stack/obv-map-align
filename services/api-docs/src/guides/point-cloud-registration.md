<!-- 1.0.0 -->
### 把现场点云对齐到 BIM

reference_pcd 传固定参考云，moving_pcd 传现场云。两份 PCD 使用米、Z 轴向上并重力对齐。options 为 JSON 文本。先用 pose_only=true 快速看位姿，需要输出文件时去掉此选项。voxel_size_m 为降采样体素边长（0.035–0.15 米），inlier_distance_m 为内点距离阈值（0.05–0.25 米）。调大阈值会放宽匹配判定。

下方使用同一组合成墙面验证流程。检查 status、review_reasons 和 metrics。仅 accepted 使用 aligned_pose，矩阵左乘现场齐次列向量得到参考坐标。needs_review 只预览 candidate_pose，no_match 检查尺度、重叠与重复结构。defer_files=true 时先返回位姿，继续查 poll，待 files_status 为 ready 后按 files 链接下载。
