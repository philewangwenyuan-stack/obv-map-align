//! Enrich only the specs selected by the authenticated service registry.
use serde_json::{json, Value};
use std::sync::OnceLock;

fn describe(node: &mut Value, fields: &Value, planner: bool) {
    if let Some(items) = node.as_array_mut() {
        for item in items {
            describe(item, fields, planner);
        }
        return;
    }
    let Some(obj) = node.as_object_mut() else {
        return;
    };
    for (key, value) in obj {
        if matches!(key.as_str(), "example" | "examples" | "default" | "enum") {
            continue;
        }
        if matches!(key.as_str(), "properties" | "headers") {
            if let Some(props) = value.as_object_mut() {
                for (name, schema) in props {
                    if schema.is_object()
                        && schema["description"].is_null()
                        && fields[name.as_str()].is_string()
                    {
                        schema["description"] = fields[name.as_str()].clone();
                    }
                    // Optional fields may be omitted, but the planning validators reject explicit null.
                    if planner {
                        if let Some(types) = schema["type"].as_array_mut() {
                            types.retain(|t| t != "null");
                        }
                    }
                    describe(schema, fields, planner);
                }
            }
            continue;
        }
        if key == "parameters" {
            if let Some(list) = value.as_array_mut() {
                for p in list {
                    if let Some(name) = p["name"].as_str() {
                        if p["description"].is_null() && fields[name].is_string() {
                            p["description"] = fields[name].clone()
                        }
                    }
                }
            }
        }
        describe(value, fields, planner);
    }
}

pub fn enrich(name: &str, doc: &mut Value) {
    static FIELDS: OnceLock<Value> = OnceLock::new();
    let fields = FIELDS.get_or_init(|| serde_json::from_str(include_str!("fields.json")).unwrap());
    let (md, script) = match name {
        "map-align" => (include_str!("map-align.md"), include_str!("map-align.py")),
        "obv-pcd" => (include_str!("obv-pcd.md"), include_str!("obv-pcd.py")),
        "point-cloud-registration" => (
            include_str!("point-cloud-registration.md"),
            include_str!("point-cloud-registration.py"),
        ),
        "workface-split" => (include_str!("workface-split.md"), ""),
        "workorder-dispatch" => (include_str!("workorder-dispatch.md"), ""),
        "v1" => (include_str!("v1.md"), ""),
        _ => return,
    };
    let (marker, text) = md.split_once('\n').unwrap();
    let version = marker.trim_start_matches("<!-- ").trim_end_matches(" -->");
    let mut guide = format!("**使用指南 · {version}**\n\n{text}");
    if name != "v1" {
        guide.push_str("\n\n默认同步。异步传 Prefer: respond-async，收到 202 后用原凭证 GET poll。完成后按 result 或 files 取回结果。遇到 429 请退避，结果通常保留 15 分钟。");
    }
    if !script.is_empty() {
        guide.push_str("\n\n### 可运行的文件上传示例\n\nPython 3 标准库。环境变量 REG_HOST 填网关 HTTPS 根地址，OBV_ACCESS_TOKEN 填本人令牌原文。脚本生成合成数据并调用真实服务。\n\n```python\n");
        guide.push_str(include_str!("upload.py").trim_end());
        guide.push('\n');
        guide.push_str(script.trim_end());
        guide.push_str("\n```");
    }
    let tag = &mut doc["tags"][0];
    tag["description"] = json!(guide);
    tag["x-guide-version"] = json!(version);
    let planner = name.starts_with("work");
    if planner || name == "v1" {
        let examples: Value = serde_json::from_str(include_str!("examples.json")).unwrap();
        if name == "workface-split" && doc["paths"].get("/api/workface-split/v2/split").is_some() {
            let media = &mut doc["paths"]["/api/workface-split/v2/split"]["post"]["requestBody"]
                ["content"]["application/json"];
            media.as_object_mut().unwrap().remove("example");
            media["examples"] = examples["splitV2"].clone();
        }
        let (path, cases) = match name {
            "workface-split" => ("/api/workface-split/v1/split", examples["split"].clone()),
            "workorder-dispatch" => (
                "/api/workorder-dispatch/v1/dispatch",
                examples["dispatch"].clone(),
            ),
            _ => (
                "/api/v1/tasks",
                json!({
                    "balanced":{"summary":"V2 均衡拆分","value":{"algorithm":"workface-split","version":"2.0.0","inputs":{"request":examples["splitV2"]["balanced"]["value"]}}},
                    "split":{"summary":"带柱区域拆分","value":{"algorithm":"workface-split","inputs":{"request":examples["split"]["column"]["value"]}}},
                    "dispatch":{"summary":"容量匹配","value":{"algorithm":"workorder-dispatch","inputs":{"request":examples["dispatch"]["capacity"]["value"]}}}
                }),
            ),
        };
        let body = &mut doc["paths"][path]["post"]["requestBody"]["content"]["application/json"];
        body.as_object_mut().unwrap().remove("example");
        body["examples"] = cases;
        if planner {
            let results: Value = serde_json::from_str(include_str!("results.json")).unwrap();
            let mut response = doc["paths"][path]["post"]["responses"]["200"].clone();
            let label = if name == "workface-split" {
                "长条三等分"
            } else {
                "容量匹配"
            };
            response["description"] = json!(format!("场景示例「{label}」的实际计算结果"));
            response["content"]["application/json"]["example"] = results[name].clone();
            doc["paths"][path]["post"]["responses"]["200"] = response.clone();
            let job = &mut doc["paths"][format!("/api/{name}/v1/jobs/{{id}}/result")]["get"]
                ["responses"]["200"];
            job["content"]["application/json"]["example"] = results[name].clone();
        }
    }
    if name == "map-align" {
        let ex = &mut doc["paths"]["/api/map-align/v1/align"]["post"]["requestBody"]["content"]
            ["application/json"]["example"];
        for side in ["reference", "moving"] {
            ex[side]["pgm_base64"] = json!(include_str!("grid.b64").trim());
        }
    }
    if name == "workorder-dispatch" {
        let schemas = &mut doc["components"]["schemas"];
        schemas["Robot"]["properties"]["status"]["description"] =
            json!("AVAILABLE 可接单（默认），BUSY 忙碌，OFFLINE 离线。");
        schemas["Order"]["properties"]["status"]["description"]=json!("PENDING 待派（默认），ASSIGNED 已分配，DISPATCHED 已下发，RUNNING 执行中，COMPLETED 完成，INTERRUPTED 中断，RELEASED 确认释放。");
        schemas["Dispatch"]["properties"]["mode"]["description"] = json!(
            "INCREMENTAL 增量追加（默认），LOCAL_REBALANCE 局部优化，GLOBAL_REPLAN 重排可动后缀。"
        );
    }
    describe(doc, fields, planner);
}
