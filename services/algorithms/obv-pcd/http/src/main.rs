mod openapi;
use algo_runtime as rt;
use axum::{
    body::to_bytes,
    extract::{DefaultBodyLimit, FromRequest, Multipart, Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::{
    io,
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    fs,
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdout, Command},
    sync::{Mutex, Semaphore},
    time::{sleep, timeout},
};

struct Worker {
    child: Child,
    output: BufReader<ChildStdout>,
    last: Instant,
    _live: rt::Live,
}
impl Worker {
    fn start() -> io::Result<Self> {
        let mut child = Command::new("obv-pcd")
            .arg("--worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        Ok(Self {
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            last: Instant::now(),
            _live: rt::Live::new(),
        })
    }
    async fn run(&mut self, msg: String, p: &rt::Progress) -> io::Result<Value> {
        self.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(msg.as_bytes())
            .await?;
        loop {
            let mut s = String::new();
            if self.output.read_line(&mut s).await? == 0 {
                return Err(io::Error::other("converter exited"));
            }
            match s.trim() {
                "sampling" => p.set("sampling", 35),
                "writing" => p.set("writing", 90),
                _ => return Ok(serde_json::from_str(&s)?),
            }
        }
    }
}
struct Pool {
    idle: Mutex<Vec<Worker>>,
    slots: Semaphore,
}
/// 提交 LOD ZIP、multipart 或 Viewing JSON。返回 XYZ float32 二进制 model.pcd。异步模式完成后使用 result 下载。
#[utoipa::path(post,path="/v1/convert",summary="将轻量化模型转换为 PCD",
 request_body=crate::openapi::ViewingRequest,
 responses((status=200,description="model.pcd 二进制附件"),(status=502,description="BIMBase 未配置、上游授权失败或资源不可用")))]
async fn convert(State(pool): State<Arc<Pool>>, req: Request) -> Response {
    let h = req.headers().clone();
    let ty = h
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if h.contains_key("content-encoding") {
        return rt::fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "uncompressed body required",
        );
    }
    let json = ty.starts_with("application/json");
    let mut step = "0.05".to_string();
    let data = if ty.starts_with("multipart/form-data") {
        let mut form = match Multipart::from_request(req, &()).await {
            Ok(v) => v,
            Err(e) => return e.into_response(),
        };
        let mut file = None;
        loop {
            let f = match form.next_field().await {
                Ok(Some(f)) => f,
                Ok(None) => break,
                Err(e) => return e.into_response(),
            };
            match f.name() {
                Some("file") if file.is_none() => {
                    file = Some(match f.bytes().await {
                        Ok(d) => d,
                        Err(e) => return e.into_response(),
                    })
                }
                Some("resolution_m") => {
                    step = match f.text().await {
                        Ok(s) if s.len() < 64 => s,
                        _ => return StatusCode::BAD_REQUEST.into_response(),
                    }
                }
                _ => {
                    return rt::fail(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "unexpected or duplicate field",
                    )
                }
            }
        }
        let Some(bytes) = file else {
            return rt::fail(StatusCode::UNPROCESSABLE_ENTITY, "file required");
        };
        bytes
    } else if json || ty.starts_with("application/zip") {
        match to_bytes(req.into_body(), 32 << 20).await {
            Ok(d) => d,
            Err(_) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        }
    } else {
        return rt::fail(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Expected JSON, ZIP or multipart/form-data",
        );
    };
    if json && data.len() > 4 << 20 {
        return rt::fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Viewing JSON exceeds 4 MiB",
        );
    }
    let Ok(dir) = tempfile::tempdir() else {
        return StatusCode::INSUFFICIENT_STORAGE.into_response();
    };
    if fs::write(dir.path().join("input"), data).await.is_err() {
        return StatusCode::INSUFFICIENT_STORAGE.into_response();
    }
    rt::submit(h, move |p| async move {
        let _slot = pool.slots.acquire().await.unwrap();
        let msg = format!("{}\n", json!({"dir":dir.path(),"json":json,"step":step}));
        let w = pool.idle.lock().await.pop();
        let Ok(mut worker) = w.map(Ok).unwrap_or_else(Worker::start) else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        p.set("reading", 10);
        let result = match timeout(Duration::from_secs(120), worker.run(msg, &p)).await {
            Ok(Ok(j)) => j,
            Ok(Err(_)) => return rt::fail(StatusCode::BAD_GATEWAY, "converter failed"),
            Err(_) => return rt::fail(StatusCode::GATEWAY_TIMEOUT, "converter timed out"),
        };
        worker.last = Instant::now();
        pool.idle.lock().await.push(worker);
        let code = StatusCode::from_u16(result["status"].as_u64().unwrap_or(500) as u16).unwrap();
        if !code.is_success() {
            return rt::fail(
                code,
                result["error"].as_str().unwrap_or("conversion failed"),
            );
        }
        let Ok(bytes) = fs::read(dir.path().join("model.pcd")).await else {
            return StatusCode::INSUFFICIENT_STORAGE.into_response();
        };
        let mut r = (
            [
                ("content-type", "application/octet-stream"),
                ("cache-control", "no-store"),
                ("content-disposition", "attachment; filename=\"model.pcd\""),
            ],
            bytes,
        )
            .into_response();
        for key in ["points", "b3dm-faces", "i3dm-faces", "instances"] {
            let header = format!("x-pcd-{key}")
                .parse::<axum::http::HeaderName>()
                .unwrap();
            r.headers_mut()
                .insert(header, result[key].to_string().parse().unwrap());
        }
        r
    })
    .await
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    if std::env::args_os().len() > 1 {
        use std::os::unix::process::CommandExt;
        let error = std::process::Command::new("obv-pcd")
            .args(std::env::args_os().skip(1))
            .exec();
        panic!("cannot launch CLI: {error}");
    }
    let c = rt::init("obv-pcd");
    assert_eq!(c.threads, 1);
    let pool = Arc::new(Pool {
        idle: Mutex::new((0..c.min).map(|_| Worker::start().unwrap()).collect()),
        slots: Semaphore::new(c.max),
    });
    let bg = pool.clone();
    rt::cleanup();
    tokio::spawn(async move {
        loop {
            sleep(Duration::from_secs(1)).await;
            let mut v = bg.idle.lock().await;
            let mut i = 0;
            v.retain_mut(|w| {
                if !matches!(w.child.try_wait(), Ok(None)) {
                    return false;
                }
                i += 1;
                i <= c.min || w.last.elapsed() < c.idle
            });
            while rt::LIVE.load(std::sync::atomic::Ordering::Relaxed) < c.min {
                if let Ok(w) = Worker::start() {
                    v.push(w)
                } else {
                    break;
                }
            }
        }
    });
    let app = Router::new()
        .route(
            "/internal/jobs/{id}/cancel",
            axum::routing::post(rt::cancel_job),
        )
        .route("/openapi.json", axum::routing::get(openapi::spec))
        .route("/health", get(|| async { Json(json!({"status":"ok"})) }))
        .route("/metrics", get(|| async { rt::metrics() }))
        .route(
            "/v1/jobs/{id}",
            get(|h: HeaderMap, Path(id): Path<String>| async move { rt::lookup(&h, &id, false) }),
        )
        .route(
            "/v1/jobs/{id}/result",
            get(|h: HeaderMap, Path(id): Path<String>| async move { rt::lookup(&h, &id, true) }),
        )
        .route("/v1/convert", post(convert))
        .layer(DefaultBodyLimit::max(32 << 20))
        .with_state(pool);
    axum::serve(
        tokio::net::TcpListener::bind("0.0.0.0:8080").await.unwrap(),
        app,
    )
    .await
    .unwrap()
}
