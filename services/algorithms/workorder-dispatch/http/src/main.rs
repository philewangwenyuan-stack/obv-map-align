mod openapi;
#[path = "../../../../platform/unified-api/src/planning.rs"]
mod planning;
const NAME: &str = "workorder-dispatch";
const ROUTE: &str = "/v1/dispatch";
const RESULT: &str = "queues";
include!("../../../planning/http.rs");
fn routes(app: Router<Arc<Pool>>) -> Router<Arc<Pool>> {
    app.route(ROUTE, post(plan))
}

/// JSON 最大 4 MiB，坐标为同一平面 XY 米。默认保留已有队列，仅追加待分配和已确认释放的工单。只返回建议，需校验原计划版本后应用。
#[utoipa::path(post,path="/v1/dispatch",summary="工单分配与重调度",request_body=crate::planning::Dispatch,
responses((status=200,description="队列、变更、未分配工单及预计工期（秒）",body=crate::openapi::Proposal),(status=413,description="JSON 超过 4 MiB")))]
async fn plan(State(pool): State<Arc<Pool>>, req: Request) -> Response {
    handle(pool, req, false).await
}
