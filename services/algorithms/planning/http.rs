use algo_runtime as rt;
use axum::{
    body::to_bytes,
    extract::{DefaultBodyLimit, Path, Request, State},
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
        let mut child = Command::new(NAME)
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
                return Err(io::Error::other("planner exited"));
            }
            match s.trim() {
                "clipping" => p.set("clipping", 35),
                "assigning" => p.set("assigning", 35),
                "checking" => p.set("checking", 90),
                _ => return Ok(serde_json::from_str(&s)?),
            }
        }
    }
}
struct Pool {
    idle: Mutex<Vec<Worker>>,
    slots: Semaphore,
    deadline: Duration,
}

async fn handle(pool: Arc<Pool>, req: Request, v2: bool) -> Response {
    let h = req.headers().clone();
    if rt::owner(&h).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if h.contains_key("content-encoding")
        || !h
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.split(';').next() == Some("application/json"))
    {
        return rt::fail(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "expected application/json",
        );
    }
    let Ok(bytes) = to_bytes(req.into_body(), 4 << 20).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
        return rt::fail(StatusCode::BAD_REQUEST, "invalid JSON");
    };
    if !(if v2 {
        planning::valid_v2(&v)
    } else {
        planning::valid(NAME, &v)
    }) {
        return rt::fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid planning fields, limits or ownership",
        );
    }
    let v = if v2 { json!({"split_v2":v}) } else { v };
    let msg = format!("{v}\n");
    rt::submit(h, move |p| async move {
        let _slot = pool.slots.acquire().await.unwrap();
        let idle = pool.idle.lock().await.pop();
        let Ok(mut worker) = idle.map(Ok).unwrap_or_else(Worker::start) else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        p.set("reading", 10);
        let result = match timeout(pool.deadline, worker.run(msg, &p)).await {
            Ok(Ok(j)) if j["error"].is_string() || j[RESULT].is_array() => j,
            Ok(_) => return rt::fail(StatusCode::BAD_GATEWAY, "planner protocol error"),
            Err(_) => return rt::fail(StatusCode::GATEWAY_TIMEOUT, "planner timed out"),
        };
        worker.last = Instant::now();
        pool.idle.lock().await.push(worker);
        if let Some(e) = result["error"].as_str() {
            return rt::fail(StatusCode::UNPROCESSABLE_ENTITY, e);
        }
        Json(result).into_response()
    })
    .await
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    if std::env::args_os().len() > 1 {
        use std::os::unix::process::CommandExt;
        let error = std::process::Command::new(NAME)
            .args(std::env::args_os().skip(1))
            .exec();
        panic!("cannot launch CLI: {error}");
    }
    let c = rt::init(NAME);
    assert_eq!(c.threads, 1);
    let pool = Arc::new(Pool {
        idle: Mutex::new((0..c.min).map(|_| Worker::start().unwrap()).collect()),
        slots: Semaphore::new(c.max),
        deadline: Duration::from_secs(
            std::env::var("PLANNER_TIMEOUT_S")
                .map(|s| s.parse::<u64>().expect("invalid PLANNER_TIMEOUT_S"))
                .unwrap_or(90)
                .clamp(1, 90),
        ),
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
        );
    let app = routes(app)
        .layer(DefaultBodyLimit::max(32 << 20))
        .with_state(pool);
    axum::serve(
        tokio::net::TcpListener::bind(
            std::env::var("PLANNER_BIND").unwrap_or_else(|_| "0.0.0.0:8080".into()),
        )
        .await
        .unwrap(),
        app,
    )
    .await
    .unwrap()
}
