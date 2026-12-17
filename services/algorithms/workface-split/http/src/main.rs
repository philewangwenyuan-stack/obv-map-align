mod openapi;
#[path = "../../../../platform/unified-api/src/planning.rs"]
mod planning;
const NAME: &str = "workface-split";
const ROUTE: &str = "/v1/split";
const RESULT: &str = "orders";
include!("../../../planning/http.rs");

/// JSON 最大 4 MiB，坐标为同一平面 XY 米。按连通域生成工单，线段之间的转场距离为直线估算，执行前须检查路径。
#[utoipa::path(post,path="/v1/split",summary="作业面拆分",request_body=crate::planning::Split,
responses((status=200,description="作业单元与分段几何",body=crate::openapi::SplitResult),(status=413,description="JSON 超过 4 MiB")))]
async fn plan(State(pool): State<Arc<Pool>>, req: Request) -> Response {
    handle(pool, req, false).await
}

fn routes(app: Router<Arc<Pool>>) -> Router<Arc<Pool>> {
    app.route(ROUTE, post(plan))
        .route("/v2/split", post(plan_v2))
}

/// 最多 4 MiB。面积目标允许偏差，最大面积为硬上限。复核提示和通行筛查不能替代真实路径校验。
#[utoipa::path(post,path="/v2/split",summary="作业面拆分 V2 · 面积均衡与施工复核",request_body=crate::planning::SplitV2,
responses((status=200,description="工单、几何与复核提示",body=crate::openapi::ResultV2),(status=413,description="JSON 超过 4 MiB"),(status=422,description="参数、几何或拆分规模无效")))]
async fn plan_v2(State(pool): State<Arc<Pool>>, req: Request) -> Response {
    handle(pool, req, true).await
}
