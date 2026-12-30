use super::*;
#[derive(OpenApi)]
#[openapi(
    paths(submit, list, detail, results, cancel, retry, register, datasets),
    components(schemas(Submit, Dataset))
)]
struct Api;
pub(super) async fn spec(h: HeaderMap) -> Res<Json<Value>> {
    user(&h)?;
    let mut v = json!(Api::openapi());
    v["info"] = json!({"title":"HDM 持久任务与数据集","version":"2.0.0","description":"上传文件后使用项目内文件 ID 或不可变版本 ID 提交。轮询 data.poll，SUCCEEDED 后读取 results，只有 ACCEPTED 可自动应用位姿。"});
    v["components"]["securitySchemes"] =
        json!({"Bearer":{"type":"http","scheme":"bearer","bearerFormat":"JWT"}});
    v["security"] = json!([{"Bearer":[]}]);
    v["paths"]["/api/v2/tasks"]["post"]["requestBody"]["content"]["application/json"]["example"] = json!({"project_id":Uuid::nil(),"algorithm":"workface-split","inputs":{"request":Uuid::nil()}});
    let body =
        &mut v["paths"]["/api/v2/tasks"]["post"]["requestBody"]["content"]["application/json"];
    let original = body.as_object_mut().unwrap().remove("example").unwrap();
    body["examples"] = json!({"split":{"summary":"工作面划分","value":original},"inspection":{"summary":"有向 BIM 偏差 2.0.0，替换项目与三个文件 UUID","value":{"project_id":"10000000-0000-4000-8000-000000000001","algorithm":"point-cloud-deviation","version":"2.0.0","aligned_in_metres":true,"inputs":{"reference_file_id":"10000000-0000-4000-8000-000000000002","aligned_file_id":"10000000-0000-4000-8000-000000000003","bim_file_id":"10000000-0000-4000-8000-000000000004"},"parameters":{"min_mm":10,"max_mm":500,"inspection":{"direction":"both","cell_m":0.05,"tolerance_mm":10}}}}});
    body["examples"]["spatial"] = json!({"summary":"米制点云分块与裁剪，替换项目和点云 UUID","value":{"project_id":"10000000-0000-4000-8000-000000000001","algorithm":"point-cloud-spatial","version":"1.0.0","inputs":{"cloud":"10000000-0000-4000-8000-000000000002"},"parameters":{"lod":0,"tile_m":16,"roi":[-20,-20,0,20,20,5]}}});
    v["paths"]["/api/v2/tasks"]["post"]["description"] = json!(concat!(
        include_str!("spatial.md"),
        "\n\n",
        include_str!("inspection.md")
    ));
    v["paths"]["/api/v2/tasks/{id}/results"]["get"]["responses"]["200"]["description"]=json!("data.files 返回文件名到 UUID 的映射，report_file_id 为报告 UUID，sha256 按文件名索引。偏差 2.0.0 另含 version、distance、reference_points、valid、skipped、inside、boundary、outside、selected、noise、statistics、faces、clusters、measured、unassociated、cluster_count 和 review_required。无支持点时统计为 null。");
    Ok(Json(v))
}
