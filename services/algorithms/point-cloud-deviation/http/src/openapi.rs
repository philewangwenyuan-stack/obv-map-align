use super::*;
#[derive(OpenApi)]
#[openapi(
    paths(submit, status, results, cancel, retry, forget),
    components(schemas(Input, Params, inspection::Face, inspection::Inspection))
)]
struct Spec;
pub(super) async fn spec(h: HeaderMap) -> Result<Response> {
    user(&h)?;
    Ok(([("cache-control", "no-store")], Json(document(false))).into_response())
}
pub(super) async fn standalone() -> Json<Value> {
    Json(document(true))
}
fn document(alias: bool) -> Value {
    let mut v = json!(Spec::openapi());
    v["info"]["title"] = json!("HDM算法平台 · 三维点云偏差分析");
    v["info"]["description"]=json!("先上传同一局部米制坐标系的参考与现场 PCD。使用项目文件 UUID 提交，按 poll 查询，成功后从文件中心下载。无符号最近采样距离仅供筛查。");
    v["servers"] = json!([{"url":"/"}]);
    v["security"] = json!([{"DigitalBearer":[]}]);
    v["components"]["securitySchemes"] =
        json!({"DigitalBearer":{"type":"http","scheme":"bearer","bearerFormat":"JWT"}});
    let guide = include_str!("../../../../api-docs/src/guides/point-cloud-deviation.md");
    v["tags"] = json!([{"name":"三维点云偏差分析","description":guide,"x-guide-version":"1.0.0"}]);
    let mut paths = json!({});
    for (path, mut item) in v["paths"].as_object().unwrap().clone() {
        let endpoint = if alias {
            match path.as_str() {
                "/api/v1/algorithms/point-cloud-deviation/tasks" => {
                    "/api/point-cloud-deviation/v1/analyze"
                }
                "/api/v1/tasks/{id}" => "/api/point-cloud-deviation/v1/jobs/{id}",
                "/api/v1/tasks/{id}/cancel" => "/api/point-cloud-deviation/v1/jobs/{id}/cancel",
                "/api/v1/tasks/{id}/retry" => "/api/point-cloud-deviation/v1/jobs/{id}/retry",
                _ => "/api/point-cloud-deviation/v1/jobs/{id}/result",
            }
        } else {
            &path
        };
        for op in item.as_object_mut().unwrap().values_mut() {
            op["operationId"] = json!(format!("deviation_{}", op["operationId"].as_str().unwrap()));
            op["tags"] = json!(["三维点云偏差分析"]);
            if let Some(fields) = op["parameters"].as_array_mut() {
                for field in fields {
                    field["description"] = json!("偏差任务 ID，dev- 加 UUID");
                }
            }
            for (code, msg) in [
                ("400", "参数无效"),
                ("401", "登录失效"),
                ("403", "无权限"),
                ("404", "资源不可见"),
                ("429", "请求过多"),
                ("502", "文件中心不可用"),
            ] {
                op["responses"][code] = json!({"description":msg});
            }
            if endpoint.ends_with("analyze") || endpoint.ends_with("/tasks") {
                op["requestBody"]["content"]["application/json"]["example"] = json!({"algorithm":CODE,"project_id":"10000000-0000-4000-8000-000000000001","reference_file_id":"10000000-0000-4000-8000-000000000002","aligned_file_id":"10000000-0000-4000-8000-000000000003","aligned_in_metres":true,"parameters":Params::default()});
                op["responses"]["202"]["content"]["application/json"] = json!({"schema":{"type":"object"},"example":{"code":0,"data":{"status":"QUEUED","task_id":"dev-10000000-0000-4000-8000-000000000004","poll":"/api/v1/tasks/dev-10000000-0000-4000-8000-000000000004"}}});
            }
        }
        paths[endpoint] = item;
    }
    if alias {
        paths["/api/point-cloud-deviation/health"] = json!({"get":{"tags":["三维点云偏差分析"],"operationId":"deviation_health","summary":"服务健康检查","security":[],"responses":{"200":{"description":"可响应"}}}});
    }
    v["paths"] = paths;
    v
}
