//! The map adapter dispatches three operations from one Axum fallback.
//! Keep the existing detailed YAML constraints for pose and quality objects.
use axum::Json;
use serde_json::{json, Value};
use utoipa::OpenApi;

#[derive(OpenApi)]
#[openapi(paths(place, align, files))]
struct MapApi;

#[allow(dead_code)]
#[utoipa::path(post,path="/v1/place",summary="根据 SLAM 原点放置地图",responses((status=200,description="放置结果")))]
fn place() {}
#[allow(dead_code)]
#[utoipa::path(post,path="/v1/align",summary="配准两张地图 · JSON",responses((status=200,description="配准结果")))]
fn align() {}
#[allow(dead_code)]
#[utoipa::path(post,path="/v2/align",summary="配准两张地图 · 原始 PGM 和 YAML",responses((status=200,description="配准结果")))]
fn files() {}

pub async fn spec() -> Json<Value> {
    let mut doc = json!(MapApi::openapi());
    let mut yaml: Value = serde_yaml_ng::from_str(include_str!("../../docs/openapi.yaml"))
        .expect("invalid map contract");
    doc["components"] = yaml["components"].take();
    doc["components"]
        .as_object_mut()
        .unwrap()
        .remove("securitySchemes");
    doc["info"]["version"] = yaml["info"]["version"].take();
    for (path, item) in doc["paths"].as_object_mut().unwrap() {
        let contract = &mut yaml["paths"][path]["post"];
        item["post"]["requestBody"] = contract["requestBody"].take();
        item["post"]["responses"] = contract["responses"].take();
        item["post"]["description"] = json!(format!(
            "兼容旧路径 {path}。姿态单位为米、弧度。配准返回 needs_review 时仅可预览候选位姿。"
        ));
    }
    let grid = json!({"pgm_name":"map.pgm","pgm_base64":"UDUKMiAyCjI1NQr+/gAA","yaml_text":"image: map.pgm\nresolution: 0.05\norigin: [0,0,0]\nnegate: 0\noccupied_thresh: 0.65\nfree_thresh: 0.196\n"});
    let pose = json!({"x_m":0,"y_m":0,"yaw_rad":0});
    doc["paths"]["/v1/place"]["post"]["requestBody"]["content"]["application/json"]["example"] =
        json!({"map":grid,"slam_origin_in_obv":pose});
    doc["paths"]["/v1/align"]["post"]["requestBody"]["content"]["application/json"]["example"] =
        json!({"reference":grid,"moving":grid,"reference_grid_pose_in_obv":pose});
    doc["paths"]["/v1/place"]["post"]["responses"]["200"]["content"]["application/json"]
        ["example"] = json!({
        "status":"placed","grid_pose_in_obv":{"x_m":0,"y_m":0,"yaw_rad":0,"yaw_deg":0},
        "slam_origin_in_obv":{"x_m":0,"y_m":0,"yaw_rad":0,"yaw_deg":0},
        "yaml_image_name_mismatch":false,"corners_in_obv_m":[[0,0],[0.1,0],[0.1,0.1],[0,0.1]]
    });
    let result = json!({"description":"原始放置或配准结果","content":{"application/json":{"schema":{
                "oneOf":[{"$ref":"#/components/schemas/PlaceResult"},{"$ref":"#/components/schemas/AlignResult"}]}}}});
    Json(algo_runtime::openapi::complete(
        doc,
        "map-align",
        "二维地图配准",
        Some(result),
    ))
}
#[test]
fn valid_contract() {
    let yaml: Value = serde_yaml_ng::from_str(include_str!("../../docs/openapi.yaml")).unwrap();
    for path in MapApi::openapi().paths.paths.keys() {
        assert!(yaml["paths"][path]["post"]["requestBody"].is_object());
    }
}
