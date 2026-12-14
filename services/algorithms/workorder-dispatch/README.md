# 工单分配与重调度

通过[统一任务 API](../../../docs/unified-api.md)提交以下 JSON。独立网关接口为 `POST /api/workorder-dispatch/v1/dispatch`，Bearer 鉴权，Body 直接传 inputs.request。默认同步，异步传 `Prefer: respond-async`，收到 202 后按 poll 查询并取 result。通常保留 15 分钟。CLI 通过标准输入输出使用同一 JSON 契约。

```json
{"algorithm":"workorder-dispatch","inputs":{"request":{"plan_version":"v1","robots":[{"id":"A","capabilities":["grind"],"pose":[0,0],"remaining_area_m2":100,"grind_mps":0.25,"travel_mps":1,"turn_rad_s":1}],"orders":[{"id":"w1","area_m2":4,"entry":[0,0],"exit":[4,0],"grind_m":4}]}}}
```

## 计划快照

每次传完整的 plan_version、robots、orders。ID 与版本为 1–128 字节的非空字符串。按各机器人现有执行顺序排列工单，允许不同机器人交叉列出。首次可直接使用[作业面拆分](../workface-split/README.md)返回的 orders。后续必须补充现场状态和归属，不能将旧拆分结果当成实时计划。

- 机器人有唯一 id、米制 pose、capabilities、remaining_area_m2、grind_mps、travel_mps 和 turn_rad_s。速度范围为 0.001–100。remaining_area_m2 已扣除完成量，尚未扣除队列剩余量。ready_s 默认 0，表示额外等待秒数。仅 AVAILABLE（默认）且具备 grind 能力可新增派单。BUSY、OFFLINE 保留原队列，有在手任务时产生告警。
- 活跃工单提供唯一 id、剩余面积 area_m2、剩余研磨长度 grind_m、起终点 entry 和 exit。可传 transition_m 与 turns，缺省为 0。所有位置须使用同一米制平面坐标系。正在执行的单使用当前位置和剩余量。
- PENDING 为默认状态，不能传 robot_id。其余状态须提供快照内的原 robot_id。ASSIGNED 表示尚未下发。RUNNING 必须排在该机器人活跃队列首位。DISPATCHED、RUNNING 和 locked=true 的工单以及它们之前的队列前缀固定。
- COMPLETED、INTERRUPTED 只进入 held。中断单产生复核提示，确认剩余范围后用新 ID 提交剩余任务。RELEASED 需平台确认撤销并传 revoke_confirmed=true，只派给其他机器人。算法无法自行核实现场回执。

## 调度模式

| mode | 对已有工单的影响 |
|---|---|
| INCREMENTAL（默认） | 原归属和顺序不变，追加 PENDING 和 RELEASED |
| LOCAL_REBALANCE | 增量后尝试转移未锁定的 ASSIGNED 队尾单，每次须缩短整体工期并同时达到收益阈值 |
| GLOBAL_REPLAN | 显式重排可用机器人的可动后缀，可能改归属和顺序。未能完整分配则回退增量，并返回 fallback |

ASSIGNED 传 planned_start_s 后，距开工不超过 freeze_s（默认 600 秒）时也锁定。局部模式默认 min_gain_s=300、min_gain_ratio=0.05，转移上限取 max_transfers（默认 1）和可动工单数乘 max_transfer_ratio（默认 0.2）向上取整的较小值。传入 since_rebalance_s 且小于 cooldown_s（默认 300）时跳过局部转移。省略时间字段时平台无法推断冻结和冷却时间。

优先分配可选机器人少的大单，再比较各候选队尾的预计完成时间。工时按研磨长度、进场直线距离、段间转场和每次 π 弧度转向估算。存在漏单且候选池不超过 24 张时，最多搜索 50000 个节点修复容量冲突，优先增加已分配面积。启发式结果不保证全局最优。工时不含绕障和多机避让。

## 应用建议

结果 proposal_only=true。queues 是建议的完整活跃队列，start_s、finish_s 和 makespan_s 均相对快照时刻。owner_changes 只列归属变更，顺序以 queues 为准。检查 unassigned、held、alerts 和 needs_review。任务成功不保证全部派完。调用方在同一事务中比对原计划版本、锁定状态及撤销回执，再保存新队列并递增版本。如果版本已变，丢弃建议并按新快照重算。此服务不写业务库、不发机器人指令。

最多 64 台机器人、1024 张工单、4 MiB 请求。独立接口的 400、413、415、422 分别表示 JSON 错误、过大请求、媒体类型错误及无效快照或超额原队列。队列满返回 429，Worker 超时返回 504。
