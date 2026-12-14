use super::*;
use utoipa::{OpenApi, ToSchema};
#[allow(dead_code)]
#[derive(ToSchema)]
struct Unit {
    id: String,
    area_m2: f64,
    entry: [f64; 2],
    exit: [f64; 2],
    grind_m: f64,
    transition_m: f64,
    turns: u32,
}
#[allow(dead_code)]
#[derive(ToSchema)]
struct Geometry {
    component: u32,
    /// 子多边形列表，每项依次为外环和各内环
    patches: Vec<Vec<Vec<[f64; 2]>>>,
    /// 按执行顺序排列的研磨线段，不含跨段转场
    segments: Vec<[[f64; 2]; 2]>,
}
#[allow(dead_code)]
#[derive(ToSchema)]
pub(super) struct SplitResult {
    valid_area_m2: f64,
    components: u32,
    requires_path_check: bool,
    orders: Vec<Unit>,
    geometry: std::collections::BTreeMap<String, Geometry>,
}
#[derive(OpenApi)]
#[openapi(paths(super::plan), components(schemas(planning::Split)))]
struct Api;
pub async fn spec() -> Json<Value> {
    let mut doc = json!(Api::openapi());
    let op = &mut doc["paths"][ROUTE]["post"];
    op["requestBody"]["content"]["application/json"]["example"] = json!({"surface_id":"F1-v1","polygon":[[0,0],[12,0],[12,4],[0,4]],"obstacles":[[[4,1],[6,1],[6,3],[4,3]]],"max_area_m2":10});
    op["responses"]["200"]["content"]["application/json"]["example"] = json!({"valid_area_m2":4,"components":1,"requires_path_check":true,"orders":[{"id":"F1-1","entry":[0,0.5],"exit":[4,0.5],"area_m2":4,"grind_m":4,"transition_m":0,"turns":0}],"geometry":{"F1-1":{"component":1,"segments":[[[0,0.5],[4,0.5]]],"patches":[[[[0,0],[4,0],[4,1],[0,1],[0,0]]]]}}} );
    let result = op["responses"]["200"].clone();
    Json(rt::openapi::complete(doc, NAME, "作业面拆分", Some(result)))
}
