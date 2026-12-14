use super::*;
use utoipa::{OpenApi, ToSchema};
#[allow(dead_code)]
#[derive(ToSchema)]
struct Slot {
    id: String,
    start_s: f64,
    finish_s: f64,
}
#[allow(dead_code)]
#[derive(ToSchema)]
struct Queue {
    robot_id: String,
    sequence: Vec<Slot>,
    remaining_area_m2: f64,
}
#[allow(dead_code)]
#[derive(ToSchema)]
struct Change {
    id: String,
    from: String,
    to: String,
}
#[allow(dead_code)]
#[derive(ToSchema)]
struct Issue {
    id: Option<String>,
    robot_id: Option<String>,
    reason: String,
}
#[allow(dead_code)]
#[derive(ToSchema)]
pub(super) struct Proposal {
    plan_version: String,
    mode: String,
    proposal_only: bool,
    queues: Vec<Queue>,
    owner_changes: Vec<Change>,
    unassigned: Vec<Issue>,
    held: Vec<String>,
    alerts: Vec<Issue>,
    makespan_s: f64,
    needs_review: bool,
    fallback: Option<String>,
}
#[derive(OpenApi)]
#[openapi(
    paths(super::plan),
    components(schemas(planning::Dispatch, planning::Order, planning::Robot))
)]
struct Api;
pub async fn spec() -> Json<Value> {
    let mut doc = json!(Api::openapi());
    let op = &mut doc["paths"][ROUTE]["post"];
    op["requestBody"]["content"]["application/json"]["example"] = json!({"plan_version":"v1","robots":[{"id":"A","capabilities":["grind"],"pose":[0,0],"remaining_area_m2":100,"grind_mps":0.25,"travel_mps":1,"turn_rad_s":1}],"orders":[{"id":"w1","area_m2":4,"entry":[0,0],"exit":[4,0],"grind_m":4}]});
    op["responses"]["200"]["content"]["application/json"]["example"] = json!({"plan_version":"v1","proposal_only":true,"mode":"INCREMENTAL","queues":[{"robot_id":"A","sequence":[{"id":"w1","start_s":0,"finish_s":16}],"remaining_area_m2":96}],"owner_changes":[{"id":"w1","from":"","to":"A"}],"makespan_s":16,"unassigned":[],"alerts":[],"held":[],"needs_review":false} );
    let result = op["responses"]["200"].clone();
    Json(rt::openapi::complete(
        doc,
        NAME,
        "工单分配与重调度",
        Some(result),
    ))
}
