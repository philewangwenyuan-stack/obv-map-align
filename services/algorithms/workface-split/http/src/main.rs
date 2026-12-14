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
    handle(pool, req).await
}
