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
#[allow(dead_code)]
#[derive(ToSchema)]
pub(super) struct ResultV2 {
    #[serde(flatten)]
    base: SplitResult,
    /// 实际扫描方向（度），从 X 正向逆时针计算
    selected_angle_deg: f64,
    /// 未提供阈值、尚未做的筛查，passage 为通行宽度，strip 为线段长度
    unchecked: Vec<String>,
    /// 工单编号到复核原因的映射，仅列存在提示的工单
    review: std::collections::BTreeMap<String, Vec<String>>,
    /// 有未检查项或异常提示时为真。即使为假也须校验路径
    needs_review: bool,
}
#[derive(OpenApi)]
#[openapi(
    paths(super::plan, super::plan_v2),
    components(schemas(planning::Split, planning::SplitV2))
)]
struct Api;
pub async fn spec() -> Json<Value> {
    let mut doc = json!(Api::openapi());
    let op = &mut doc["paths"][ROUTE]["post"];
    op["requestBody"]["content"]["application/json"]["example"] = json!({"surface_id":"F1-v1","polygon":[[0,0],[12,0],[12,4],[0,4]],"obstacles":[[[4,1],[6,1],[6,3],[4,3]]],"max_area_m2":10});
    op["responses"]["200"]["content"]["application/json"]["example"] = json!({"valid_area_m2":4,"components":1,"requires_path_check":true,"orders":[{"id":"F1-1","entry":[0,0.5],"exit":[4,0.5],"area_m2":4,"grind_m":4,"transition_m":0,"turns":0}],"geometry":{"F1-1":{"component":1,"segments":[[[0,0.5],[4,0.5]]],"patches":[[[[0,0],[4,0],[4,1],[0,1],[0,0]]]]}}} );
    let mut result = op["responses"]["200"].clone();
    doc["info"]["version"] = json!("2.0.0");
    let schema = &mut doc["components"]["schemas"]["SplitV2"];
    schema["additionalProperties"] = json!(false);
    schema["properties"]["direction_mode"]["enum"] = json!(["AUTO", "LONG_EDGE", "FIXED"]);
    schema["properties"]["direction_mode"]["default"] = json!("AUTO");
    schema["allOf"] = json!([
      {"if":{"required":["obstacles"],"properties":{"obstacles":{"description":"存在禁施工区域时须填写外扩距离","minItems":1}}},"then":{"required":["obstacle_clearance_m"]}},
      {"if":{"required":["direction_mode"],"properties":{"direction_mode":{"description":"指定方向时须传角度","const":"FIXED"}}},"then":{"required":["angle_deg"]},"else":{"not":{"required":["angle_deg"]}}}
    ]);
    for prop in schema["properties"].as_object_mut().unwrap().values_mut() {
        if let Some(t) = prop["type"].as_array_mut() {
            t.retain(|x| x != "null");
        }
    }
    for name in ["min_area_m2", "min_passage_width_m", "min_strip_length_m"] {
        schema["properties"][name]["exclusiveMinimum"] = json!(0);
        schema["properties"][name]["maximum"] =
            json!(if name == "min_area_m2" { 1e7 } else { 1e9 });
    }
    let op = &mut doc["paths"]["/v2/split"]["post"];
    op["requestBody"]["content"]["application/json"]["example"] = json!({"surface_id":"F2","polygon":[[0,0],[4,0],[4,1],[0,1]],"width_m":1,"overlap":0,"wall_clearance_m":0,"target_area_m2":4,"max_area_m2":5});
    op["responses"]["200"]["content"]["application/json"]["example"] = json!({"valid_area_m2":4,"components":1,"requires_path_check":true,"orders":[{"id":"F2-1","entry":[0,0.5],"exit":[4,0.5],"area_m2":4,"grind_m":4,"transition_m":0,"turns":0}],"geometry":{"F2-1":{"component":1,"segments":[[[0,0.5],[4,0.5]]],"patches":[[[[0,0],[0,1],[4,1],[4,0],[0,0]]]]}},"selected_angle_deg":0,"unchecked":["passage","strip"],"review":{},"needs_review":true});
    result["description"] = json!("按提交版本返回 V1 或 V2 拆分结果");
    result["content"]["application/json"]["schema"] = json!({"anyOf":[{"$ref":"#/components/schemas/SplitResult"},{"$ref":"#/components/schemas/ResultV2"}]});
    Json(rt::openapi::complete(doc, NAME, "作业面拆分", Some(result)))
}
