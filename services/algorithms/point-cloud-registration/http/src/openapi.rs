use axum::Json;
use serde_json::{json, Value};
use utoipa::{OpenApi, ToSchema};

#[allow(dead_code)]
#[derive(ToSchema)]
pub(super) struct RegistrationForm {
    /// 固定 BIM 点云，单位米、Z 轴向上
    #[schema(value_type=String,format=Binary)]
    reference_pcd: Vec<u8>,
    /// 现场点云，单位米，与参考点云重力对齐
    #[schema(value_type=String,format=Binary)]
    moving_pcd: Vec<u8>,
    /// JSON 文本，最多 16 KiB。支持 async、pose_only、defer_files、structure_weights。voxel_size_m 为 0.035–0.15，inlier_distance_m 为 0.05–0.25。
    #[schema(example = r#"{"async":true,"voxel_size_m":0.05,"inlier_distance_m":0.15}"#)]
    options: Option<String>,
}

#[allow(dead_code)]
#[derive(ToSchema)]
struct RigidPose {
    x_m: f64,
    y_m: f64,
    z_m: f64,
    roll_deg: f64,
    pitch_deg: f64,
    yaw_deg: f64,
    /// 4×4 齐次矩阵，将移动点变换至参考系
    matrix: Vec<Vec<f64>>,
}
#[allow(dead_code)]
#[derive(ToSchema)]
pub(super) struct RegistrationReport {
    job_id: String,
    /// running、accepted、needs_review、no_match 或 failed
    status: String,
    /// queued 表示排队。defer_files 提前返回位姿时，继续按 poll 查询文件。
    stage: Option<String>,
    #[schema(minimum = 0, maximum = 100)]
    progress: Option<u8>,
    queue_position: Option<usize>,
    poll: Option<String>,
    aligned_pose: Option<RigidPose>,
    /// 需要复核时只能预览候选，正式位姿为 null
    candidate_pose: Option<RigidPose>,
    review_reasons: Option<Vec<String>>,
    metrics: Option<Value>,
    files_status: Option<String>,
    /// aligned.pcd、overlay.pcd 和 deviation.pcd 对应的相对下载路径
    files: Option<Value>,
    reference_cache: Option<String>,
    pose_ms: Option<u64>,
    solver_ms: Option<u64>,
}
#[derive(OpenApi)]
#[openapi(
    paths(super::submit, super::status, super::download),
    components(schemas(RegistrationForm, RegistrationReport, RigidPose))
)]
struct RegistrationApi;
pub async fn spec() -> Json<Value> {
    let mut doc = json!(RegistrationApi::openapi());
    doc["paths"]["/v1/align"]["post"]["responses"]["200"]["content"]["application/json"]
        ["example"] = json!({
        "job_id":"pcd123","status":"needs_review","stage":"completed","progress":100,"aligned_pose":null,
        "review_reasons":["low_total_overlap"],"files_status":"ready","files":{"overlay.pcd":"/api/point-cloud-registration/v1/jobs/pcd123/files/overlay.pcd"}
    });
    let file = &mut doc["paths"]["/v1/jobs/{id}/files/{name}"]["get"];
    file["responses"]["200"]["content"]["application/octet-stream"]["schema"] =
        json!({"type":"string","format":"binary"});
    file["parameters"][1]["schema"]["enum"] =
        json!(["aligned.pcd", "overlay.pcd", "deviation.pcd"]);
    Json(algo_runtime::openapi::complete(
        doc,
        "point-cloud-registration",
        "三维点云配准",
        None,
    ))
}
