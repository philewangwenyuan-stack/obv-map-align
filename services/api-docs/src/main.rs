//! Same-origin documentation portal. Only configured internal targets are
//! contacted. Caller credentials terminate at APISIX and are never forwarded.
mod guides;
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

#[derive(Clone)]
struct App {
    client: reqwest::Client,
    services: Arc<BTreeMap<String, Value>>,
}

async fn home(h: HeaderMap) -> Html<String> {
    let mode = h
        .get("x-docs-mode")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("jwt");
    let options = match mode {
        "key" => "<option value=ApiKey>API Key</option>",
        "both" => {
            "<option value=DigitalBearer>数字平台 JWT</option><option value=ApiKey>API Key</option>"
        }
        _ => "<option value=DigitalBearer>数字平台 JWT</option>",
    };
    Html(include_str!("../web/index.html").replace("<!--auth-->", options))
}

fn visible(s: &Value, kind: &str, user: &str) -> bool {
    match kind {
        "jwt" => s["digital_jwt"] == true,
        "key" => {
            s["clients"] == json!(["*"])
                || s["clients"]
                    .as_array()
                    .is_some_and(|v| v.iter().any(|u| u == user))
        }
        _ => false,
    }
}

// Make schema and response names unique even when services both define Error.
fn qualify(v: &mut Value, prefix: &str) {
    match v {
        Value::Object(obj) => {
            for (k, x) in obj {
                if k == "$ref" {
                    if let Some((group, name)) = x
                        .as_str()
                        .and_then(|r| r.strip_prefix("#/components/"))
                        .and_then(|r| r.split_once('/'))
                    {
                        *x = json!(format!("#/components/{group}/{prefix}_{name}"));
                    }
                } else {
                    qualify(x, prefix)
                }
            }
        }
        Value::Array(a) => {
            for x in a {
                qualify(x, prefix)
            }
        }
        _ => (),
    }
}
fn merge(out: &mut Value, name: &str, mut spec: Value) -> Result<(), StatusCode> {
    let prefix = name.replace('-', "_");
    qualify(&mut spec, &prefix);
    let bad = StatusCode::BAD_GATEWAY;
    let paths = spec["paths"].as_object().ok_or(bad)?;
    if paths.is_empty() {
        return Err(bad);
    }
    for (path, item) in paths {
        if !path.starts_with(&format!("/api/{name}/")) || !out["paths"][path].is_null() {
            return Err(bad);
        }
        out["paths"][path] = item.clone();
    }
    if let Some(groups) = spec["components"].as_object() {
        for (group, items) in groups {
            if group == "securitySchemes" {
                continue;
            }
            for (key, value) in items.as_object().ok_or(bad)? {
                let id = format!("{prefix}_{key}");
                if !out["components"][group][&id].is_null() {
                    return Err(bad);
                }
                out["components"][group][id] = value.clone();
            }
        }
    }
    out["tags"]
        .as_array_mut()
        .unwrap()
        .extend(spec["tags"].as_array().ok_or(bad)?.clone());
    Ok(())
}
async fn specs(
    state: App,
    h: HeaderMap,
    filter: Option<String>,
) -> Result<Json<Value>, StatusCode> {
    let header = |key: &str| {
        h.get(key)
            .and_then(|s| s.to_str().ok())
            .filter(|s| !s.is_empty())
            .ok_or(StatusCode::UNAUTHORIZED)
    };
    let user = header("x-consumer-username")?;
    let kind = header("x-docs-auth")?;
    let (scheme, auth) = match kind {
        "jwt" => (
            "DigitalBearer",
            json!({"type":"http","scheme":"bearer","bearerFormat":"JWT"}),
        ),
        "key" => (
            "ApiKey",
            json!({"type":"apiKey","in":"header","name":"X-API-Key"}),
        ),
        _ => return Err(StatusCode::UNAUTHORIZED),
    };
    let mut doc = json!({"openapi":"3.1.0","info":{"title":"高精数字地图算法服务平台","version":"1.0.0",
        "description":"通过 APISIX 调用真实服务。单次上传上限 32 MiB。异步请求添加 Prefer: respond-async，使用返回的 poll 查询进度。请勿将访问令牌粘贴到请求示例或 URL。"},
        "servers":[{"url":"/"}],"tags":[],"paths":{},"security":[{(scheme):[]}],
        "components":{"securitySchemes":{(scheme):auth}}});
    let mut requests = tokio::task::JoinSet::new();
    for (name, service) in state.services.iter() {
        if filter.as_ref().is_some_and(|n| n != name) || !visible(service, kind, user) {
            continue;
        }
        let url = format!(
            "http://{}/openapi.json",
            service["target"].as_str().unwrap()
        );
        let client = state.client.clone();
        let id = name.clone();
        requests.spawn(async move {
            let spec = client
                .get(url)
                .send()
                .await?
                .error_for_status()?
                .json::<Value>()
                .await?;
            Ok::<_, reqwest::Error>((id, spec))
        });
    }
    if requests.is_empty() {
        return Err(StatusCode::NOT_FOUND);
    }
    let mut items = BTreeMap::new();
    while let Some(response) = requests.join_next().await {
        let (name, spec) = response
            .map_err(|_| StatusCode::BAD_GATEWAY)?
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        items.insert(name, spec);
    }
    for (name, mut spec) in items {
        guides::enrich(&name, &mut spec);
        if filter.is_some() {
            doc["info"]["title"] = spec["info"]["title"].clone();
            doc["info"]["version"] = spec["info"]["version"].clone();
        }
        merge(&mut doc, &name, spec)?;
    }
    Ok(Json(doc))
}

async fn asset(Path(file): Path<String>) -> Response {
    match file.as_str() {
        "app.js" => (
            [("content-type", "text/javascript; charset=utf-8")],
            include_str!("../web/app.js"),
        )
            .into_response(),
        "scalar.js" | "LICENSE" => match tokio::fs::read(format!("/assets/{file}")).await {
            Ok(bytes) => (
                [(
                    "content-type",
                    if file == "LICENSE" {
                        "text/plain"
                    } else {
                        "text/javascript"
                    },
                )],
                bytes,
            )
                .into_response(),
            Err(_) => StatusCode::NOT_FOUND.into_response(),
        },
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut services = BTreeMap::new();
    for path in std::fs::read_dir(
        std::env::var("DOCS_MANIFEST_DIR").unwrap_or_else(|_| "/manifests".into()),
    )
    .unwrap()
    {
        let path = path.unwrap().path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let s: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        if s["openapi"] != true {
            continue;
        }
        let name = s["name"].as_str().unwrap().to_owned();
        assert!(services.insert(name, s).is_none());
    }
    assert!(!services.is_empty());
    let app = App {
        services: Arc::new(services),
        client: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(4))
            .build()
            .unwrap(),
    };
    let router=Router::new()
        .route("/health",get(||async{"ok"}))
        .route("/docs",get(home)).route("/docs/",get(home)).route("/docs/{service}",get(home))
        .route("/_docs/{file}",get(asset))
        .route("/openapi.json",get(|State(app):State<App>,h:HeaderMap|async move{specs(app,h,None).await}))
        .route("/api/{name}/openapi.json",get(|State(app):State<App>,h:HeaderMap,Path(name):Path<String>|async move{specs(app,h,Some(name)).await}))
        .layer(axum::middleware::map_response(|mut r:Response|async move{
            let headers=r.headers_mut();
            headers.insert("cache-control","no-store".parse().unwrap());
            headers.insert("referrer-policy","no-referrer".parse().unwrap());
            headers.insert("x-content-type-options","nosniff".parse().unwrap());
            headers.insert("content-security-policy","default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; worker-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'".parse().unwrap());
            r
        })).with_state(app);
    axum::serve(
        tokio::net::TcpListener::bind(
            std::env::var("DOCS_BIND").unwrap_or_else(|_| "0.0.0.0:8080".into()),
        )
        .await
        .unwrap(),
        router,
    )
    .await
    .unwrap();
}

#[test]
fn isolates_clients_and_refs() {
    let s = json!({"clients":["a"],"digital_jwt":false});
    assert!(visible(&s, "key", "a") && !visible(&s, "key", "b") && !visible(&s, "jwt", "a"));
    let mut v = json!([{"$ref":"#/components/schemas/Error"}]);
    qualify(&mut v, "bim");
    assert_eq!(v[0]["$ref"], "#/components/schemas/bim_Error");
}
