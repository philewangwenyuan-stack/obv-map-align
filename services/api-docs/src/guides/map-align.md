<!-- 2.0.0 -->
### 已知原点时放置，未知相对位置时配准

已知 SLAM 原点时选择 /v1/place，传一张地图和 slam_origin_in_obv。示例是分辨率 0.05 米的 2×2 栅格，覆盖边长 0.1 米的正方形。检查四角和朝向，再放到 OBV 平面。

两张地图配准用 /v1/align 的 JSON 或 /v2/align 的文件表单。参考图固定，移动图向参考图对齐。每张图的 PGM 与 YAML 须配对。参考图左下角位姿和 SLAM 原点位姿二选一，XY 单位米，偏航从 X 正向逆时针计弧度。局部地图可选 partial_overlap，内部结构显著时选 interior_weighted。

下方脚本用同一地图测试 /v2/align。accepted 才能采用正式位姿，needs_review 时检查候选叠图、墙体覆盖和冲突区，no_match 时核对分辨率与重叠区域。
