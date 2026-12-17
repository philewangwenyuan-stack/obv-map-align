//! Shared JSON contract for the gateway and the two planning workers.
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;
use utoipa::ToSchema;

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Split {
    /// 同一作业面及几何版本唯一标识，最多 96 字节
    surface_id: String,
    /// 平面 XY 米，简单多边形。所有环顶点合计最多 4096。
    polygon: Vec<[f64; 2]>,
    /// 同坐标系的禁作业多边形，最多 256 个
    #[serde(default)]
    obstacles: Vec<Vec<[f64; 2]>>,
    #[schema(default = 0.8, minimum = 0.01, maximum = 100)]
    width_m: Option<f64>,
    #[schema(default = 0.1, minimum = 0, maximum = 0.95)]
    overlap: Option<f64>,
    #[schema(default = 100, minimum = 0.01, maximum = 10000000)]
    max_area_m2: Option<f64>,
    /// 默认等于最大面积，不能超过最大面积
    #[schema(minimum = 0.01)]
    target_area_m2: Option<f64>,
    #[schema(default = 0.05, minimum = 0, maximum = 100)]
    wall_clearance_m: Option<f64>,
    #[schema(default = 0, minimum = 0, maximum = 100)]
    obstacle_clearance_m: Option<f64>,
    /// 从 X 正向逆时针旋转，单位度
    #[schema(default=0,minimum=-360,maximum=360)]
    angle_deg: Option<f64>,
}
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Robot {
    id: String,
    /// AVAILABLE（默认）、BUSY、OFFLINE，仅 AVAILABLE 可新增派单
    status: Option<String>,
    capabilities: Vec<String>,
    pose: [f64; 2],
    /// 扣除已完成面积后、预留队列前的剩余额度
    remaining_area_m2: f64,
    #[schema(minimum = 0.001, maximum = 100)]
    grind_mps: f64,
    #[schema(minimum = 0.001, maximum = 100)]
    travel_mps: f64,
    #[schema(minimum = 0.001, maximum = 100)]
    turn_rad_s: f64,
    /// 从当前时刻至可开始队列的额外等待秒数
    ready_s: Option<f64>,
}
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Order {
    id: String,
    /// PENDING（默认）、ASSIGNED、DISPATCHED、RUNNING、COMPLETED、INTERRUPTED、RELEASED
    status: Option<String>,
    /// PENDING 不传，其他必填，RELEASED 填原机器人
    robot_id: Option<String>,
    locked: Option<bool>,
    /// 原计划距开工秒数。传入后，冻结窗口内的 ASSIGNED 工单不可转移。
    planned_start_s: Option<f64>,
    revoke_confirmed: Option<bool>,
    /// 未完成面积、研磨长度、起终点。COMPLETED 和 INTERRUPTED 可省略。
    area_m2: Option<f64>,
    grind_m: Option<f64>,
    entry: Option<[f64; 2]>,
    exit: Option<[f64; 2]>,
    transition_m: Option<f64>,
    turns: Option<u32>,
}
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Dispatch {
    /// 原计划版本，调用方应用前须原子校验
    plan_version: String,
    /// INCREMENTAL（默认）、LOCAL_REBALANCE、GLOBAL_REPLAN
    mode: Option<String>,
    /// 按现有队列顺序传入，最多 1024 张
    orders: Vec<Order>,
    robots: Vec<Robot>,
    #[schema(default = 300, minimum = 0)]
    min_gain_s: Option<f64>,
    #[schema(default = 0.05, minimum = 0, maximum = 1)]
    min_gain_ratio: Option<f64>,
    #[schema(default = 1, minimum = 0, maximum = 64)]
    max_transfers: Option<u32>,
    #[schema(default = 0.2, minimum = 0, maximum = 1)]
    max_transfer_ratio: Option<f64>,
    #[schema(default = 600, minimum = 0)]
    freeze_s: Option<f64>,
    #[schema(default = 300, minimum = 0)]
    cooldown_s: Option<f64>,
    /// 距上次应用局部优化的秒数。缺省表示不在冷却期。
    since_rebalance_s: Option<f64>,
}
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitV2 {
    /// 作业面版本标识，最多 96 字节，几何、算法或工艺改变时换新标识
    surface_id: String,
    /// 米制 XY 外边界，至少三个顶点，所有环最多 4096 个顶点
    polygon: Vec<[f64; 2]>,
    /// 禁施工多边形，默认空，最多 256 个
    obstacles: Option<Vec<Vec<[f64; 2]>>>,
    /// 设备有效研磨宽度（米）
    #[schema(minimum = 0.01, maximum = 100)]
    width_m: f64,
    /// 相邻扫描带期望重叠比例
    #[schema(default = 0.1, minimum = 0, maximum = 0.95)]
    overlap: Option<f64>,
    /// 墙边施工内缩距离（米），不代表机身净空
    #[schema(default = 0.05, minimum = 0, maximum = 100)]
    wall_clearance_m: Option<f64>,
    /// 障碍物外扩距离（米），有障碍物时必填，允许明确传 0
    #[schema(minimum = 0, maximum = 100)]
    obstacle_clearance_m: Option<f64>,
    /// AUTO 自动比较方向（默认），LONG_EDGE 沿最长边，FIXED 指定角度
    direction_mode: Option<String>,
    /// 仅 FIXED 时必填，从 X 正方向逆时针计度
    #[schema(minimum=-360,maximum=360)]
    angle_deg: Option<f64>,
    /// 期望每单面积（平方米），可适度超出目标，不超过最大值
    #[schema(minimum = 0.01, maximum = 10000000)]
    target_area_m2: f64,
    /// 每单面积硬上限（平方米），不得小于目标
    #[schema(minimum = 0.01, maximum = 10000000)]
    max_area_m2: f64,
    /// 最小期望面积（平方米），大于零且不超过目标，默认目标的 20%
    min_area_m2: Option<f64>,
    /// 最小通行宽度（米），大于零，省略则未校验
    min_passage_width_m: Option<f64>,
    /// 最小有效研磨线段长度（米），大于零，省略则未校验
    min_strip_length_m: Option<f64>,
}

fn valid_split(s: Split) -> bool {
    let cap = s.max_area_m2.unwrap_or(100.);
    return id(&s.surface_id)
        && s.surface_id.len() <= 96
        && s.obstacles.len() <= 256
        && s.polygon.len() + s.obstacles.iter().map(Vec::len).sum::<usize>() <= 4096
        && std::iter::once(&s.polygon)
            .chain(&s.obstacles)
            .all(|p| p.len() >= 3 && p.iter().all(xy))
        && (0.01..=100.).contains(&s.width_m.unwrap_or(0.8))
        && (0.0..=0.95).contains(&s.overlap.unwrap_or(0.1))
        && (0.01..=1e7).contains(&cap)
        && (0.01..=cap).contains(&s.target_area_m2.unwrap_or(cap))
        && [s.wall_clearance_m, s.obstacle_clearance_m]
            .iter()
            .all(|v| (0.0..=100.).contains(&v.unwrap_or(0.)))
        && s.angle_deg.unwrap_or(0.).abs() <= 360.;
}
pub fn valid_v2(v: &Value) -> bool {
    if !v.is_object() {
        return false;
    }
    let Ok(s) = serde_json::from_value::<SplitV2>(v.clone()) else {
        return false;
    };
    let fixed = s.direction_mode.as_deref() == Some("FIXED");
    if !matches!(
        s.direction_mode.as_deref(),
        None | Some("AUTO" | "LONG_EDGE" | "FIXED")
    ) || fixed != s.angle_deg.is_some()
        || (s.obstacles.as_ref().is_some_and(|x| !x.is_empty()) && s.obstacle_clearance_m.is_none())
        || s.min_area_m2
            .is_some_and(|a| a <= 0. || a > s.target_area_m2)
        || [s.min_passage_width_m, s.min_strip_length_m]
            .into_iter()
            .flatten()
            .any(|x| x <= 0. || x > 1e9)
        || v.as_object().unwrap().values().any(Value::is_null)
    {
        return false;
    }
    valid_split(Split {
        surface_id: s.surface_id,
        polygon: s.polygon,
        obstacles: s.obstacles.unwrap_or_default(),
        width_m: Some(s.width_m),
        overlap: s.overlap,
        wall_clearance_m: s.wall_clearance_m,
        obstacle_clearance_m: s.obstacle_clearance_m,
        angle_deg: s.angle_deg,
        target_area_m2: Some(s.target_area_m2),
        max_area_m2: Some(s.max_area_m2),
    })
}

fn id(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 128
}
fn xy(p: &[f64; 2]) -> bool {
    p.iter().all(|x| x.abs() <= 1e8)
}
pub fn valid(code: &str, v: &Value) -> bool {
    if v.as_object().is_none_or(|o| o.values().any(Value::is_null)) {
        return false;
    }
    if code == "workface-split" {
        let Ok(s) = serde_json::from_value::<Split>(v.clone()) else {
            return false;
        };
        return valid_split(s);
    }
    if ["orders", "robots"].iter().any(|k| {
        v[*k].as_array().is_none_or(|items| {
            items.iter().any(|item| {
                item.as_object()
                    .is_none_or(|o| o.values().any(Value::is_null))
            })
        })
    }) {
        return false;
    }
    let Ok(d) = serde_json::from_value::<Dispatch>(v.clone()) else {
        return false;
    };
    let mut ids = HashSet::new();
    let mut seen = HashSet::new();
    let mut active = HashSet::new();
    code == "workorder-dispatch"
        && (0.0..=1.).contains(&d.max_transfer_ratio.unwrap_or(0.2))
        && [d.freeze_s, d.cooldown_s, d.since_rebalance_s]
            .iter()
            .flatten()
            .all(|v| (0.0..=1e9).contains(v))
        && id(&d.plan_version)
        && matches!(
            d.mode.as_deref(),
            None | Some("INCREMENTAL" | "LOCAL_REBALANCE" | "GLOBAL_REPLAN")
        )
        && (0.0..=1e8).contains(&d.min_gain_s.unwrap_or(0.))
        && (0.0..=1.).contains(&d.min_gain_ratio.unwrap_or(0.))
        && d.max_transfers.unwrap_or(1) <= 64
        && (1..=64).contains(&d.robots.len())
        && (1..=1024).contains(&d.orders.len())
        && d.robots.iter().all(|r| {
            id(&r.id)
                && ids.insert(r.id.as_str())
                && xy(&r.pose)
                && matches!(
                    r.status.as_deref(),
                    None | Some("AVAILABLE" | "BUSY" | "OFFLINE")
                )
                && r.capabilities.len() <= 64
                && r.capabilities.iter().all(|s| id(s))
                && [r.grind_mps, r.travel_mps, r.turn_rad_s]
                    .iter()
                    .all(|x| (0.001..=100.).contains(x))
                && [r.remaining_area_m2, r.ready_s.unwrap_or(0.)]
                    .iter()
                    .all(|x| (0.0..=1e9).contains(x))
        })
        && d.orders.iter().all(|o| {
            let status = o.status.as_deref().unwrap_or("PENDING");
            if !(0.0..=1e9).contains(&o.planned_start_s.unwrap_or(0.)) {
                return false;
            }
            let owner = o.robot_id.as_deref().unwrap_or("");
            if !id(&o.id) || !seen.insert(&o.id) || (status != "PENDING" && !ids.contains(owner)) {
                return false;
            }
            let unlocked = !o.locked.unwrap_or(false);
            match status {
                "PENDING" if unlocked && o.robot_id.is_none() => (),
                "RELEASED" if unlocked && o.revoke_confirmed == Some(true) => (),
                "COMPLETED" | "INTERRUPTED" => return true,
                "ASSIGNED" | "DISPATCHED" | "RUNNING" => {
                    if !active.insert(owner) && status == "RUNNING" {
                        return false;
                    }
                }
                _ => return false,
            }
            [o.area_m2, o.grind_m]
                .iter()
                .all(|x| x.is_some_and(|n| (1e-12..=1e9).contains(&n)))
                && o.entry.as_ref().is_some_and(xy)
                && o.exit.as_ref().is_some_and(xy)
                && (0.0..=1e9).contains(&o.transition_m.unwrap_or(0.))
                && o.turns.unwrap_or(0) <= 100000
        })
}
