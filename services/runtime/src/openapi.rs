//! Common contract for the algorithm HTTP adapters. Only the internal
//! documentation service consumes this endpoint. It selects gateway auth.
use serde_json::{json, Value};

pub fn complete(mut spec: Value, name: &str, title: &str, job_result: Option<Value>) -> Value {
    let standard_jobs = job_result.is_some();
    spec["info"]["title"] = json!(title);
    spec["servers"] = json!([{"url":"/"}]);
    let job = json!({"type":"object","required":["job_id","status","stage","progress","poll"],
    "properties":{
      "job_id":{"type":"string"},"status":{"type":"string","enum":["queued","running","completed","failed"]},
      "stage":{"type":"string","description":"当前执行阶段，queued 表示等待资源"},
      "progress":{"type":"integer","minimum":0,"maximum":100},
      "queue_position":{"type":"integer","minimum":1},"elapsed_ms":{"type":"integer"},
      "poll":{"type":"string"},"http_status":{"type":"integer"},"result":{"type":"string","description":"完成后按同一身份 GET 此路径"}
    }});
    let example = json!({"job_id":"job123","status":if standard_jobs{"queued"}else{"running"},
        "stage":"queued","progress":0,"poll":format!("/api/{name}/v1/jobs/job123")});
    if let Some(result) = job_result {
        for (suffix, summary, op, body) in [
            (
                "",
                "查询任务进度",
                "jobStatus",
                json!({"description":"任务信息","content":{"application/json":{"schema":job,"example":example}}}),
            ),
            ("/result", "下载任务结果", "jobResult", result),
        ] {
            let path = format!("/v1/jobs/{{id}}{suffix}");
            let get = &mut spec["paths"][path]["get"];
            *get = json!({"operationId":op,"summary":summary,
             "parameters":[{"name":"id","in":"path","required":true,"description":"提交时返回的 job_id","schema":{"type":"string"}}],
             "responses":{"200":body,"404":{"description":"任务不存在、已过期或不属于当前用户"}}});
            if !suffix.is_empty() {
                get["responses"]["409"] = json!({"description":"任务尚未完成"});
                get["responses"]["default"] = json!({"description":"执行失败时的原 HTTP 错误"});
            }
        }
    }
    spec["paths"]["/health"] = json!({"get":{"operationId":"health","summary":"检查 HTTP 服务是否存活","security":[],
        "responses":{"200":{"description":"服务可响应","content":{"application/json":{"example":{"status":"ok"}}}}}}});
    let mut paths = json!({});
    for (path, item) in spec["paths"].as_object().unwrap() {
        let mut entry = item.clone();
        for (method, op) in entry.as_object_mut().unwrap() {
            op["tags"] = json!([title]);
            op["operationId"] = json!(format!(
                "{}_{}",
                name.replace('-', "_"),
                op["operationId"].as_str().unwrap()
            ));
            if path == "/health" {
                continue;
            }
            if method == "post" {
                let params = op
                    .as_object_mut()
                    .unwrap()
                    .entry("parameters")
                    .or_insert(json!([]))
                    .as_array_mut()
                    .unwrap();
                if !params.iter().any(|p| p["name"] == "Prefer") {
                    params.push(json!({"name":"Prefer","in":"header","required":false,"description":"省略时同步。异步请填 respond-async，收到 202 后按 poll 查询。","schema":{"type":"string","enum":["respond-async"]}}));
                }
                let schema = if standard_jobs {
                    job.clone()
                } else {
                    op["responses"]["200"]["content"]["application/json"]["schema"].clone()
                };
                op["responses"]["202"] = json!({"description":"异步受理，按 poll 轮询","content":{"application/json":{"schema":schema,"example":example}}});
                for (code, msg) in [
                    ("400", "请求参数错误"),
                    ("413", "请求体超过 32 MiB"),
                    ("415", "不支持此媒体类型"),
                    ("422", "输入或模型无效"),
                    ("503", "调度暂不可用"),
                    ("504", "执行超时"),
                ] {
                    if op["responses"][code].is_null() {
                        op["responses"][code] = json!({"description":msg});
                    }
                }
            }
            for (code, msg) in [
                ("401", "认证失败或凭证过期"),
                ("403", "未获得接口权限"),
                ("429", "网关限流或队列已满，请退避重试"),
            ] {
                op["responses"][code] = json!({"description":msg});
            }
        }
        paths[format!("/api/{name}{path}")] = entry;
    }
    spec["paths"] = paths;
    spec["tags"] = json!([{"name":title}]);
    spec
}
