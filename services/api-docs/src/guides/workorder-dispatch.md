<!-- 1.0.0 -->
### 首次派单与已有队列重调度

首次选「容量匹配」。A 余量 6 平方米，B 余量 4 平方米，预期大单给 A、小单给 B。已有计划必须按原队列顺序传完整 orders，带上 robot_id 和 status。运行中传剩余工作量和当前位置。机器人必须为 AVAILABLE 且有 grind 能力才能接新单。请求上限 4 MiB。

- INCREMENTAL 默认保留原归属和顺序，只追加新单或已确认释放的单。故障时先确认撤销，原单标 RELEASED 并传 revoke_confirmed=true。中断单先复核剩余范围。
- LOCAL_REBALANCE 只尝试转移未锁定的 ASSIGNED 队尾单。预计整体工期须同时满足秒数和比例收益。传 planned_start_s 启用开工冻结，传 since_rebalance_s 判断冷却。
- GLOBAL_REPLAN 允许重排可动后缀。RUNNING、DISPATCHED、人工锁定及冻结项和之前的队列前缀固定，无法完整分配时回退增量。

核对 queues、owner_changes、unassigned 和 alerts。服务只返回建议。数字平台须原子比对 plan_version、保存并递增版本后再下发。
