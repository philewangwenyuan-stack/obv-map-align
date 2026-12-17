# 作业面拆分

## V2 面积均衡与复核

直连 POST `/api/workface-split/v2/split`，或在统一任务顶层传 `"version":"2.0.0"`。省略版本及显式 1.0.0 继续走 V1。两版共享鉴权、资源队列和 v1/jobs 查询下载路径。[中文指南与条件必填规则](../../api-docs/src/guides/workface-split.md) · [实测请求](../../api-docs/src/guides/examples.json) 中的 splitV2。CLI 使用 `{"split_v2":请求对象}`，HTTP 直接传请求对象。

V2 对每个连通域按扫描顺序将相邻片区划为连续组，通过动态规划最小化面积偏差和小单惩罚。目标允许浮动，最大面积保持硬约束。可选通行筛查使用半通行宽度内缩和相邻接缝长度，不保证真实路径可行。返回的 orders 保持调度兼容。更换版本必须更换 surface_id 并保留历史工单。

## V1 兼容接口

通过[统一任务 API](../../../docs/unified-api.md)提交以下 JSON。也可直接向网关 `POST /api/workface-split/v1/split` 发送其中的 `inputs.request`。网关使用 Bearer，直连接口默认同步，加 `Prefer: respond-async` 后按 202 的 poll 查询并在完成后取 result。结果通常保留 15 分钟。CLI 从标准输入读取同一请求对象，向标准输出写入结果 JSON。容器用 Rust 1.88 管理 C++20 和 GEOS Worker。

```json
{"algorithm":"workface-split","inputs":{"request":{"surface_id":"F1-v1","polygon":[[0,0],[12,0],[12,4],[0,4]],"obstacles":[[[4,1],[6,1],[6,3],[4,3]]],"max_area_m2":10}}}
```

## 几何约定

使用同一平面米制 XY 坐标系，坐标绝对值不超过 10⁸。作业面与各障碍物均为简单多边形，首尾可闭合。作业面几何、障碍物、工艺参数或算法版本变化时使用新的 surface_id，最多 96 字节。工单编号为该标识加序号，调用方保存原始结果，避免重新拆分覆盖已有工单。

| 字段 | 含义 | 默认值和范围 |
|---|---|---|
| width_m | 研磨宽度 | 0.8，0.01–100 |
| overlap | 期望重叠率 | 0.1，0–0.95 |
| wall_clearance_m | 墙边内缩 | 0.05，0–100 |
| obstacle_clearance_m | 禁区外扩，圆角近似略向外取整 | 0，0–100 |
| angle_deg | 从 X 正方向逆时针旋转的扫描角 | 0，−360–360 |
| max_area_m2 | 面积硬上限 | 100，0.01–10⁷ |
| target_area_m2 | 合并上限，允许更小的尾单 | 缺省同硬上限，最小 0.01 |

使用 GEOS 依次扣除膨胀后的障碍物，在每个连通域内按不超过 width_m × (1 − overlap) 的间距均分。长带沿扫描方向细分，只合并有公共边且未超目标面积的相邻片区。保留扫描线的全部交段，验证几何总面积。

返回的 orders 可直接交给[工单调度](../workorder-dispatch/README.md)。geometry 按工单 ID 索引，patches 内每个多边形先外环再内环，segments 为有方向的研磨线段。valid_area_m2 是可作业区域面积。面积守恒无法证明机器人的实际扫掠无遗漏。transition_m 采用直线估计，turns 为段间切换次数，requires_path_check 恒为 true。下发前须结合机身轮廓、转弯空间、可达性和多机冲突复核，禁止直接从一段末端直穿禁区到达下一段。

最多 256 个障碍、4096 个输入顶点、8192 个扫描格、8192 个片区、60000 个输出环顶点和 1024 张工单。请求上限 4 MiB，结果上限 8 MiB。直连接口对无效 JSON、过大请求、不支持的媒体类型、不可用几何或超限分别返回 400、413、415、422。队列满返回 429，Worker 超时返回 504。
