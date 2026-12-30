mod center;
mod files;
mod input;
mod openapi;
mod planning;
mod tasks;
use axum::{
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;
use uuid::Uuid;

#[derive(Clone)]
struct App {
    client: reqwest::Client,
    registry: Arc<BTreeMap<String, Value>>,
    jobs: Arc<Mutex<HashMap<String, tasks::Job>>>,
    uploads: Arc<Semaphore>,
    capacity: Arc<Semaphore>,
    memory: Arc<Semaphore>,
    ttl: Duration,
}
#[derive(Debug)]
struct Error(u16, u32, &'static str);
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (
            StatusCode::from_u16(self.0).unwrap(),
            Json(json!({"code":self.1,"message":self.2})),
        )
            .into_response()
    }
}
type Reply = Result<(StatusCode, Json<Value>), Error>;
fn ok(v: Value) -> Reply {
    Ok((StatusCode::OK, Json(v)))
}
fn accepted(v: Value) -> Reply {
    Ok((StatusCode::ACCEPTED, Json(v)))
}
fn unknown() -> Error {
    Error(404, 2001, "algorithm unavailable")
}
fn missing() -> Error {
    Error(404, 3001, "task not found")
}
fn busy() -> Error {
    Error(429, 3002, "task capacity reached")
}
fn upstream() -> Error {
    Error(502, 4001, "algorithm service unavailable")
}
fn now() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

async fn envelope(req: Request, next: Next) -> Response {
    let id = header(req.headers(), "x-request-id")
        .map(str::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let r = next.run(req).await;
    if r.headers()
        .get("content-type")
        .is_some_and(|v| v == "application/octet-stream")
    {
        return r;
    }
    let status = r.status();
    let mut value = match axum::body::to_bytes(r.into_body(), 100 << 20).await {
        Ok(b) => serde_json::from_slice::<Value>(&b).unwrap_or(Value::Null),
        Err(_) => Value::Null,
    };
    let (code, message, data) = if status.is_success() {
        (json!(0), json!("success"), value)
    } else if value["code"].is_number() {
        (value["code"].take(), value["message"].take(), Value::Null)
    } else {
        (json!(1001), json!(status.canonical_reason()), Value::Null)
    };
    (
        status,
        [("cache-control", "no-store")],
        Json(json!({"code":code,"message":message,"request_id":id,"timestamp":now(),"data":data})),
    )
        .into_response()
}
fn header<'a>(h: &'a HeaderMap, k: &str) -> Option<&'a str> {
    h.get(k)?.to_str().ok().filter(|s| !s.is_empty())
}
#[derive(Clone)]
struct User {
    key: String,
    auth: String,
}
impl User {
    fn read(h: &HeaderMap) -> Result<Self, Error> {
        let denied = || Error(401, 1004, "gateway identity required");
        let user = header(h, "x-consumer-username").ok_or_else(denied)?;
        let auth = header(h, "x-platform-auth")
            .filter(|v| matches!(*v, "jwt" | "key"))
            .ok_or_else(denied)?;
        Ok(Self {
            key: user.into(),
            auth: auth.into(),
        })
    }
    fn allowed(&self, s: &Value) -> bool {
        if self.auth == "jwt" {
            s["digital_jwt"] == true
        } else {
            s["clients"] == json!(["*"])
                || s["clients"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| v == &self.key))
        }
    }
    fn service<'a>(&self, app: &'a App, code: &str) -> Result<&'a Value, Error> {
        app.registry
            .get(code)
            .filter(|s| self.allowed(s))
            .ok_or_else(unknown)
    }
}
fn describe(s: &Value) -> Value {
    let code = s["name"].as_str().unwrap();
    let mut info = s["algorithm"].clone();
    info["code"] = json!(code);
    info["docs"] = json!(format!("/docs/{code}"));
    info["openapi"] = json!(format!("/api/{code}/openapi.json"));
    info
}
#[utoipa::path(get,path="/api/v1/algorithms",summary="列出当前用户可用的算法",responses((status=200,description="算法清单")))]
async fn algorithms(State(app): State<App>, h: HeaderMap) -> Reply {
    let user = User::read(&h)?;
    let items = app
        .registry
        .values()
        .filter(|s| user.allowed(s))
        .map(describe)
        .collect::<Vec<_>>();
    ok(json!({"items":items,"total":items.len()}))
}
#[utoipa::path(get,path="/api/v1/algorithms/{code}",summary="查询算法、输入与参数",params(("code"=String,Path)),responses((status=200,description="注册信息")))]
async fn algorithm(State(app): State<App>, h: HeaderMap, Path(code): Path<String>) -> Reply {
    ok(describe(User::read(&h)?.service(&app, &code)?))
}
#[utoipa::path(get,path="/api/v1/algorithms/{code}/versions",summary="查询当前可提交的版本",params(("code"=String,Path)),responses((status=200,description="启用的版本")))]
async fn versions(State(app): State<App>, h: HeaderMap, Path(code): Path<String>) -> Reply {
    let s = User::read(&h)?.service(&app, &code)?;
    ok(
        json!({"algorithm":code,"versions":s["algorithm"].get("versions").cloned().unwrap_or_else(||json!([s["algorithm"]["version"]])),"default":s["algorithm"]["version"]}),
    )
}
fn setting(name: &str, default: usize, limit: usize) -> usize {
    let v = std::env::var(name)
        .map(|s| s.parse().expect("expected integer"))
        .unwrap_or(default);
    assert!((1..=limit).contains(&v), "invalid {name}");
    v
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    if std::env::args().nth(1).as_deref() == Some("--file-center") {
        return center::serve().await;
    }
    if std::env::args().nth(1).as_deref() == Some("--verify-files") {
        files::verify().await.expect("HDM file verification failed");
        return;
    }
    let mut registry = BTreeMap::new();
    let manifests = std::env::var("PLATFORM_MANIFEST_DIR").unwrap_or_else(|_| "/manifests".into());
    for file in std::fs::read_dir(manifests).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_none_or(|v| v != "json") {
            continue;
        }
        let s: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        if !s["algorithm"].is_object() {
            continue;
        }
        let name = s["name"].as_str().unwrap().to_owned();
        assert!(s["algorithm"]["version"].is_string() && s["target"].is_string());
        assert!(registry.insert(name, s).is_none());
    }
    assert!(!registry.is_empty());
    let app = App {
        registry: Arc::new(registry),
        jobs: Default::default(),
        uploads: Arc::new(Semaphore::new(4)),
        capacity: Arc::new(Semaphore::new(setting("TASK_MAX_COUNT", 128, 4096))),
        memory: Arc::new(Semaphore::new(setting("TASK_INPUT_MIB", 256, 2048) << 20)),
        ttl: Duration::from_secs(setting("TASK_TTL_SECONDS", 900, 900) as u64),
        client: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap(),
    };
    let bg = app.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            bg.jobs.lock().unwrap().retain(|_, j| j.live(bg.ttl));
        }
    });
    let api = Router::new()
        .route("/algorithms", get(algorithms))
        .route("/algorithms/{code}", get(algorithm))
        .route("/algorithms/{code}/versions", get(versions))
        .route("/internal/tasks/{key}", post(tasks::deliver))
        .route("/tasks", get(tasks::list).post(tasks::submit))
        .route("/tasks/{id}", get(tasks::detail).delete(tasks::delete))
        .route("/tasks/{id}/progress", get(tasks::detail))
        .route("/tasks/{id}/results", get(tasks::results))
        .route("/tasks/{id}/retry", post(tasks::retry))
        .route("/tasks/{id}/cancel", post(tasks::cancel))
        .layer(DefaultBodyLimit::max(32 << 20))
        .layer(middleware::from_fn(envelope))
        .route("/health", get(|| async { Json(json!({"status":"ok"})) }))
        .route("/openapi.json", get(openapi::spec))
        .with_state(app);
    axum::serve(
        tokio::net::TcpListener::bind(
            std::env::var("PLATFORM_BIND").unwrap_or_else(|_| "0.0.0.0:8080".into()),
        )
        .await
        .unwrap(),
        api,
    )
    .await
    .unwrap()
}
