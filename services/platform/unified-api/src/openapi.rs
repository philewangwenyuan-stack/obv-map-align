use super::*;
use utoipa::OpenApi;

#[derive(OpenApi)]
#[openapi(paths(
    super::algorithms,
    super::algorithm,
    super::versions,
    super::tasks::submit,
    super::tasks::list,
    super::tasks::detail,
    super::tasks::results,
    super::tasks::cancel,
    super::tasks::retry,
    super::tasks::delete
))]
struct Api;

pub(super) async fn spec() -> Json<Value> {
    let mut doc = json!(Api::openapi());
    doc["info"]["title"] = json!("统一算法与任务 API");
    doc["tags"] = json!([{"name":"统一算法与任务 API"}]);
    let mut progress = doc["paths"]["/api/v1/tasks/{id}"]["get"].clone();
    progress["operationId"] = json!("progress");
    progress["summary"] = json!("查询任务进度和队列位置");
    doc["paths"]["/api/v1/tasks/{id}/progress"]["get"] = progress;
    let task = json!({"type":"object","required":["algorithm","inputs"],"properties":{
    "algorithm":{"type":"string","enum":["map-align","obv-pcd","point-cloud-registration","workface-split","workorder-dispatch"]},
    "version":{"type":"string","description":"作业面拆分默认 1.0.0，使用 V2 请传 2.0.0。其他算法省略使用已部署版本"},
    "inputs":{"type":"object","description":"拆分和调度传 request 对象，最多 4 MiB。其他算法文件名字段对应 Base64 字符串。BIM 也支持 access_token 与 manifest_urn 或 viewing。"},
    "parameters":{"type":"object","description":"算法专用参数，通过算法详情查询"}
    }});
    let sample = json!({"algorithm":"point-cloud-registration","inputs":{"reference_pcd":"<Base64>","moving_pcd":"<Base64>"},"parameters":{"voxel_size_m":0.05}});
    let mut form = json!({"type":"object","required":["task"],"properties":{"task":{"type":"string","description":"JSON 元数据，文件以同级表单字段上传。","example":"{\"algorithm\":\"point-cloud-registration\",\"parameters\":{\"voxel_size_m\":0.05}}"}}});
    for key in [
        "model",
        "reference_pcd",
        "moving_pcd",
        "reference_pgm",
        "reference_yaml",
        "moving_pgm",
        "moving_yaml",
    ] {
        form["properties"][key] = json!({"type":"string","format":"binary"});
    }
    doc["paths"]["/api/v1/tasks"]["post"]["requestBody"] = json!({"required":true,"content":{
    "application/json":{"schema":task,"examples":{"registration":{"value":sample},"split":{"value":{"algorithm":"workface-split","inputs":{"request":{"surface_id":"F1-v1","polygon":[[0,0],[12,0],[12,4],[0,4]],"obstacles":[[[4,1],[6,1],[6,3],[4,3]]],"max_area_m2":10}}}},"dispatch":{"value":{"algorithm":"workorder-dispatch","inputs":{"request":{"plan_version":"v1","robots":[{"id":"A","capabilities":["grind"],"pose":[0,0],"remaining_area_m2":100,"grind_mps":0.25,"travel_mps":1,"turn_rad_s":1}],"orders":[{"id":"w1","area_m2":4,"entry":[0,0],"exit":[4,0],"grind_m":4}]}}}}}},"multipart/form-data":{"schema":form}
    }});
    doc["components"]["schemas"]["Envelope"] = json!({"type":"object","required":["code","message","request_id","timestamp","data"],"properties":{
    "code":{"type":"integer","description":"0 成功，非零为平台错误码"},"message":{"type":"string"},
    "request_id":{"type":"string"},"timestamp":{"type":"string","format":"date-time"},
    "data":{"type":["object","null"],"additionalProperties":true}
    }});
    doc["components"]["schemas"]["Task"] = json!({
        "type":"object","required":["task_id","algorithm","version","status","progress","poll"],
        "properties":{
            "task_id":{"type":"string","format":"uuid"},
            "algorithm":{"type":"string"},"version":{"type":"string"},
            "status":{"type":"string","enum":["QUEUED","RUNNING","SUCCEEDED","FAILED","CANCELLED","TIMEOUT"]},
            "stage":{"type":["string","null"]},"progress":{"type":"integer","minimum":0,"maximum":100},
            "queue_position":{"type":["integer","null"]},
            "quality_status":{"enum":["ACCEPTED","NEEDS_REVIEW","NO_MATCH",null],"description":"仅 ACCEPTED 可直接采用位姿"},
            "retryable":{"type":"boolean"},"retry_of":{"type":["string","null"]},
            "created_at":{"type":"string","format":"date-time"},"finished_at":{"type":"string","format":"date-time"},
            "poll":{"type":"string"},"results":{"type":"string"},
            "error":{"type":"object","properties":{"code":{"type":"integer"},"message":{"type":"string"},"http_status":{"type":"integer"}}},
            "files":{"type":"object","additionalProperties":{"type":"string"}},"result":{"type":"object"}
        }
    });
    for (path, item) in doc["paths"].as_object_mut().unwrap() {
        for (method, op) in item.as_object_mut().unwrap() {
            op["tags"] = json!(["统一算法与任务 API"]);
            op["operationId"] = json!(format!("platform_{}", op["operationId"].as_str().unwrap()));
            let success = if method == "post" { "202" } else { "200" };
            let mut content = json!({"schema":{"$ref":"#/components/schemas/Envelope"}});
            if path.starts_with("/api/v1/tasks") && method != "delete" && !path.ends_with("/cancel")
            {
                let mut data = json!({"$ref":"#/components/schemas/Task"});
                if method == "get" && path == "/api/v1/tasks" {
                    data = json!({"type":"object","properties":{"items":{"type":"array","items":data},
                    "total":{"type":"integer"},"limit":{"type":"integer"},"offset":{"type":"integer"}}});
                }
                content["schema"] = json!({"allOf":[{"$ref":"#/components/schemas/Envelope"},
                    {"type":"object","properties":{"data":data}}]});
            }
            if method == "post" && !path.ends_with("/cancel") {
                content["example"] = json!({"code":0,"message":"success","request_id":"request-example","timestamp":"2026-12-13T02:00:00Z","data":{"task_id":"10000000-0000-4000-8000-000000000001","algorithm":"point-cloud-registration","version":"1.0.0","status":"QUEUED","progress":0,"poll":"/api/v1/tasks/10000000-0000-4000-8000-000000000001"}})
            }
            op["responses"][success]["content"]["application/json"] = content;
            for (code, msg) in [
                ("400", "参数错误"),
                ("401", "凭证无效"),
                ("403", "无权限"),
                ("404", "不存在或不可访问"),
                ("409", "任务状态不允许该操作"),
                ("410", "结果过期"),
                ("413", "上传超过 32 MiB"),
                ("415", "不支持的媒体类型"),
                ("504", "算法超时"),
                ("422", "输入不符合算法要求"),
                ("429", "限流或容量已满"),
                ("502", "算法服务异常"),
                ("503", "调度不可用"),
            ] {
                op["responses"][code] = json!({"description":msg});
                if !matches!(code, "401" | "403" | "429" | "413") {
                    op["responses"][code]["content"]["application/json"]["schema"] =
                        json!({"$ref":"#/components/schemas/Envelope"});
                }
            }
        }
    }
    doc["paths"]["/api/v1/health"] = json!({"get":{"operationId":"platform_health","summary":"检查统一服务","tags":["统一算法与任务 API"],"security":[],"responses":{"200":{"description":"可响应"}}}});
    Json(doc)
}
