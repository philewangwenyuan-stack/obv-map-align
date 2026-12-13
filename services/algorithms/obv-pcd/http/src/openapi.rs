use axum::Json;
use serde_json::{json, Value};
use utoipa::{OpenApi, ToSchema};

/// manifest_urn 和 viewing 二选一。不要传入数字平台 JWT 作为 BIMBase 凭证。
#[allow(dead_code)]
#[derive(ToSchema)]
pub(super) struct ViewingRequest {
    /// BIMBase OAuth access_token 原文，不加 Bearer。总 JSON 限 4 MiB。
    access_token: String,
    /// 三维视图完整 manifest.json URN
    manifest_urn: Option<String>,
    /// Viewing 服务返回的转换结果，status 必须是 success
    viewing: Option<Value>,
    /// 采样步长，单位米
    #[schema(minimum = 0.005, maximum = 1, default = 0.05)]
    resolution_m: Option<f64>,
}
#[derive(OpenApi)]
#[openapi(paths(super::convert), components(schemas(ViewingRequest)))]
struct BimApi;

pub async fn spec() -> Json<Value> {
    let mut doc = json!(BimApi::openapi());
    doc["components"]["schemas"]["ViewingRequest"]["oneOf"] =
        json!([{"required":["manifest_urn"]},{"required":["viewing"]}]);
    let op = &mut doc["paths"]["/v1/convert"]["post"];
    let content = &mut op["requestBody"]["content"];
    content["application/json"]["example"] = json!({"access_token":"<BIMBase access_token>","manifest_urn":"urn:bimbox.object:translation_result_v2/example/view/manifest.json","resolution_m":0.05});
    let binary = json!({"type":"string","format":"binary"});
    content["application/zip"] = json!({"schema":binary});
    content["multipart/form-data"] = json!({"schema":{"type":"object","required":["file"],"properties":{
        "file":{"type":"string","format":"binary","description":"包含唯一 manifest.json 的 LOD ZIP"},
        "resolution_m":{"type":"number","minimum":0.005,"maximum":1,"default":0.05,"description":"采样步长（米）"}
    }}});
    let response = &mut op["responses"]["200"];
    response["content"] = json!({"application/octet-stream":{"schema":binary}});
    for header in [
        "X-PCD-Points",
        "X-PCD-B3dm-Faces",
        "X-PCD-I3dm-Faces",
        "X-PCD-Instances",
    ] {
        response["headers"][header] = json!({"schema":{"type":"integer"}});
    }
    let file = response.clone();
    Json(algo_runtime::openapi::complete(
        doc,
        "obv-pcd",
        "BIM 转点云",
        Some(file),
    ))
}
