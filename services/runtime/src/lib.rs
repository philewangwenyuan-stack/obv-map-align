pub mod openapi;
use axum::{
    body::{to_bytes, Body},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicUsize, Ordering::Relaxed},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};
use tokio::time::{sleep, timeout};

pub struct Config {
    pub name: &'static str,
    pub min: usize,
    pub max: usize,
    pub threads: usize,
    pub idle: Duration,
    mem: usize,
    cpu: usize,
    budget: usize,
    running: usize,
    queue: usize,
    wait: [u64; 2],
    redis: Option<redis::Client>,
    slots: Arc<tokio::sync::Semaphore>,
}
static CONFIG: OnceLock<Config> = OnceLock::new();
pub fn config() -> &'static Config {
    CONFIG.get().unwrap()
}
pub fn init(name: &'static str) -> &'static Config {
    CONFIG.get_or_init(|| {
        let yaml = std::env::var("ALGO_CONFIG")
            .map(|p| std::fs::read_to_string(p).expect("read scheduler yaml"))
            .unwrap_or_else(|_| include_str!("../scheduler.yaml").into());
        let root: Value = serde_yaml_ng::from_str(&yaml).expect("invalid scheduler YAML");
        let a = &root["algorithms"][name];
        let num = |v: &Value, key: &str, lo, hi| {
            let n = v[key]
                .as_u64()
                .unwrap_or_else(|| panic!("expected integer {key}")) as usize;
            assert!(n >= lo && n <= hi, "invalid {key} for {name}");
            n
        };
        // Keep legacy .env overrides. With asymmetric point-cloud workers we
        // reserve the largest thread count until a local slot is selected.
        let variable = |key: &str, default: usize| {
            std::env::var(key)
                .ok()
                .filter(|s| !s.is_empty())
                .map(|s| {
                    if key == "PCD_THREADS" {
                        s.split(',')
                            .map(|t| t.trim().parse::<usize>().expect("bad thread plan"))
                            .max()
                            .unwrap()
                    } else {
                        s.trim().parse().expect("invalid worker budget")
                    }
                })
                .unwrap_or(default)
        };
        let (wk, th, cap) = match name {
            "point-cloud-deviation" => ("DEVIATION_WORKERS", "DEVIATION_THREADS", 1),
            "map-align" => ("OBV_WORKERS", "OBV_SOLVER_THREADS", 16),
            "point-cloud-registration" => ("PCD_WORKERS", "PCD_THREADS", 8),
            "workface-split" => ("SPLIT_WORKERS", "SPLIT_THREADS", 8),
            "workorder-dispatch" => ("DISPATCH_WORKERS", "DISPATCH_THREADS", 8),
            _ => ("BIM_WORKERS", "BIM_THREADS", 8),
        };
        let max = variable(wk, num(a, "max_workers", 1, cap));
        let threads = variable(th, num(a, "threads", 1, 64));
        let cpu = num(&root, "cpu_threads", 1, 4096);
        let budget = num(&root, "memory_mib", 1, 1 << 30);
        assert!(max > 0 && max <= cap && threads > 0 && threads <= cpu && threads <= 64);
        let redis = std::env::var("ALGO_REDIS")
            .ok()
            .map(|url| redis::Client::open(url).expect("task redis URL"));
        Config {
            name,
            min: num(a, "min_workers", 0, max),
            max,
            threads,
            idle: Duration::from_secs(num(a, "idle_s", 1, 86400) as u64),
            mem: num(a, "memory_mib", 1, budget),
            cpu,
            budget,
            running: num(&root, "max_running", 1, 1024),
            queue: num(&root, "max_queued", 1, 1024),
            wait: [
                num(&root, "sync_wait_s", 1, 10) as u64,
                num(&root, "async_wait_s", 1, 600) as u64,
            ],
            slots: Arc::new(tokio::sync::Semaphore::new(max + num(a, "queue", 0, 128))),
            redis,
        }
    })
}
pub fn owner(h: &HeaderMap) -> Option<String> {
    h.get("x-consumer-username")?
        .to_str()
        .ok()
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}
pub fn prefer(h: &HeaderMap) -> bool {
    h.get("prefer").is_some_and(|v| v == "respond-async")
}
pub fn fail(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({"error":msg}))).into_response()
}

#[derive(Clone)]
pub struct Progress(Arc<Mutex<Value>>, tokio::sync::watch::Sender<bool>);
impl Progress {
    pub fn new() -> Self {
        Self(
            Arc::new(Mutex::new(json!({"stage":"queued","progress":0}))),
            tokio::sync::watch::channel(false).0,
        )
    }
    pub fn cancel(&self) {
        self.1.send_replace(true);
    }
    pub fn is_cancelled(&self) -> bool {
        *self.1.borrow()
    }
    pub async fn cancelled(&self) {
        let mut rx = self.1.subscribe();
        let _ = rx.wait_for(|v| *v).await;
    }
    pub fn set(&self, stage: &str, pct: usize) {
        *self.0.lock().unwrap() = json!({"stage":stage,"progress":pct});
    }
    pub fn add(&self, v: &mut Value) {
        if let Some(m) = v.as_object_mut() {
            m.extend(self.0.lock().unwrap().as_object().unwrap().clone());
        }
    }
}
static BUSY: AtomicUsize = AtomicUsize::new(0);
static WAIT: AtomicUsize = AtomicUsize::new(0);
static DONE: AtomicUsize = AtomicUsize::new(0);
static FAILED: AtomicUsize = AtomicUsize::new(0);
static REJECT: AtomicUsize = AtomicUsize::new(0);
static STARTS: AtomicUsize = AtomicUsize::new(0);
static EXITS: AtomicUsize = AtomicUsize::new(0);
static WAIT_MS: AtomicUsize = AtomicUsize::new(0);
static RUN_MS: AtomicUsize = AtomicUsize::new(0);
pub static LIVE: AtomicUsize = AtomicUsize::new(0);
pub struct Live;
impl Live {
    pub fn new() -> Self {
        LIVE.fetch_add(1, Relaxed);
        Self
    }
}
impl Drop for Live {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Relaxed);
    }
}
pub fn metrics() -> String {
    let c = config();
    [
        ("running", BUSY.load(Relaxed)),
        ("queued", WAIT.load(Relaxed)),
        ("workers", LIVE.load(Relaxed)),
        ("max_workers", c.max),
        ("cpu_threads", BUSY.load(Relaxed) * c.threads),
        ("memory_mib", BUSY.load(Relaxed) * c.mem),
        ("completed_total", DONE.load(Relaxed)),
        ("failed_total", FAILED.load(Relaxed)),
        ("rejected_total", REJECT.load(Relaxed)),
        ("starts_total", STARTS.load(Relaxed)),
        ("exits_total", EXITS.load(Relaxed)),
        ("wait_ms_total", WAIT_MS.load(Relaxed)),
        ("run_ms_total", RUN_MS.load(Relaxed)),
    ]
    .into_iter()
    .map(|(k, v)| format!("algo_{k}{{algorithm=\"{}\"}} {v}\n", c.name))
    .collect()
}
pub fn reserve() -> Result<tokio::sync::OwnedSemaphorePermit, StatusCode> {
    config().slots.clone().try_acquire_owned().map_err(|_| {
        REJECT.fetch_add(1, Relaxed);
        StatusCode::TOO_MANY_REQUESTS
    })
}
async fn decision(id: String, op: &'static str) -> Result<i64, StatusCode> {
    let c = config();
    let Some(client) = &c.redis else { return Ok(0) };
    tokio::task::spawn_blocking(move || -> redis::RedisResult<i64> {
        // A busy queue polls frequently. Never hold this lock over DNS or I/O.
        static POOL: Mutex<Vec<redis::Connection>> = Mutex::new(Vec::new());
        let j = json!({"name":c.name,"cpu":c.threads,"mem":c.mem,"limit":c.max,"id":id});
        let mut command = redis::cmd("EVAL");
        command
            .arg(include_str!("admission.lua"))
            .arg(1)
            .arg("tasks:v1")
            .arg(id)
            .arg(op)
            .arg(c.cpu)
            .arg(c.budget)
            .arg(c.running)
            .arg(c.queue)
            .arg(j.to_string());
        let connect = || -> redis::RedisResult<redis::Connection> {
            let t = Duration::from_secs(1);
            let conn = client.get_connection_with_timeout(t)?;
            conn.set_read_timeout(Some(t))?;
            conn.set_write_timeout(Some(t))?;
            Ok(conn)
        };
        let cached = POOL.lock().unwrap().pop();
        let mut conn = match cached {
            Some(conn) => conn,
            None => connect()?,
        };
        let result = match command.query::<i64>(&mut conn) {
            Err(e) if e.is_io_error() => {
                conn = connect()?;
                command.query::<i64>(&mut conn)?
            }
            other => other?,
        };
        let mut pool = POOL.lock().unwrap();
        if pool.len() < 8 {
            pool.push(conn);
        }
        Ok(result)
    })
    .await
    .ok()
    .and_then(Result::ok)
    .ok_or(StatusCode::SERVICE_UNAVAILABLE)
}
// Cancellation drops the ticket too. Redis TTL covers abrupt process exit.
struct Ticket(String, bool);
impl Drop for Ticket {
    fn drop(&mut self) {
        if self.1 {
            BUSY.fetch_sub(1, Relaxed);
        } else {
            WAIT.fetch_sub(1, Relaxed);
        }
        tokio::spawn(decision(self.0.clone(), "release"));
    }
}
pub async fn schedule<T>(
    id: &str,
    background: bool,
    p: &Progress,
    f: impl std::future::Future<Output = T>,
) -> Result<T, StatusCode> {
    WAIT.fetch_add(1, Relaxed);
    let mut ticket = Ticket(id.into(), false);
    let start = Instant::now();
    let mut op = "join";
    loop {
        let pos = decision(id.into(), op).await?;
        if p.is_cancelled() {
            return Err(StatusCode::CONFLICT);
        }
        if pos == 0 {
            break;
        }
        if pos < 0 || start.elapsed().as_secs() >= config().wait[background as usize] {
            REJECT.fetch_add(1, Relaxed);
            return Err(if pos == -2 {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::TOO_MANY_REQUESTS
            });
        }
        p.0.lock().unwrap()["queue_position"] = json!(pos);
        op = "poll";
        sleep(Duration::from_millis(100)).await;
    }
    STARTS.fetch_add(1, Relaxed);
    WAIT_MS.fetch_add(start.elapsed().as_millis() as usize, Relaxed);
    WAIT.fetch_sub(1, Relaxed);
    BUSY.fetch_add(1, Relaxed);
    ticket.1 = true;
    let run = Instant::now();
    p.set("starting", 5);
    let result = timeout(Duration::from_secs(153), f)
        .await
        .map_err(|_| StatusCode::GATEWAY_TIMEOUT);
    EXITS.fetch_add(1, Relaxed);
    RUN_MS.fetch_add(run.elapsed().as_millis() as usize, Relaxed);
    result
}
pub fn finish(p: &Progress, ok: bool) {
    if p.is_cancelled() {
        p.set("cancelled", 100);
        return;
    }
    if ok {
        DONE.fetch_add(1, Relaxed);
        p.set("completed", 100)
    } else {
        FAILED.fetch_add(1, Relaxed);
        p.set("failed", 100)
    }
}

// Async map/BIM responses preserve the original HTTP metadata. Only the
// caller authenticated by the gateway can retrieve the bytes.
struct Record {
    owner: String,
    progress: Progress,
    created: Instant,
    ended: Option<Instant>,
    result: Option<(StatusCode, HeaderMap, axum::body::Bytes)>,
}
static JOBS: OnceLock<Mutex<HashMap<String, Record>>> = OnceLock::new();
fn jobs() -> std::sync::MutexGuard<'static, HashMap<String, Record>> {
    JOBS.get_or_init(Default::default).lock().unwrap()
}
pub fn cleanup() {
    tokio::spawn(async {
        loop {
            sleep(Duration::from_secs(10)).await;
            jobs().retain(|_, j| j.ended.is_none_or(|t| t.elapsed().as_secs() < 900));
        }
    });
}
fn state(id: &str, j: &Record) -> Value {
    let root = format!("/api/{}/v1/jobs/{id}", config().name);
    let mut v = json!({"job_id":id,"poll":root,"elapsed_ms":j.ended.unwrap_or_else(Instant::now).duration_since(j.created).as_millis()});
    j.progress.add(&mut v);
    if let Some((code, _, _)) = &j.result {
        v["status"] = json!(if j.progress.is_cancelled() {
            "cancelled"
        } else if code.is_success() {
            "completed"
        } else {
            "failed"
        });
        v["http_status"] = json!(code.as_u16());
        v["result"] = json!(format!("{root}/result"));
    } else {
        v["status"] = json!(if v["stage"] == "queued" {
            "queued"
        } else {
            "running"
        });
    }
    v
}
// Internal only. APISIX exposes the task center endpoint, never this route.
pub async fn cancel_job(
    h: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> StatusCode {
    let map = jobs();
    match map.get(&id) {
        Some(j) if owner(&h).as_ref() == Some(&j.owner) => {
            if j.ended.is_some() {
                return StatusCode::CONFLICT;
            }
            j.progress.cancel();
            StatusCode::ACCEPTED
        }
        _ => StatusCode::NOT_FOUND,
    }
}
pub fn lookup(h: &HeaderMap, id: &str, download: bool) -> Response {
    if let Some(j) = jobs().get(id) {
        if Some(&j.owner) == owner(h).as_ref()
            && j.ended.is_none_or(|t| t.elapsed().as_secs() < 900)
        {
            if !download {
                return Json(state(id, j)).into_response();
            }
            if let Some((status, headers, b)) = &j.result {
                let mut r = Response::new(Body::from(b.clone()));
                *r.headers_mut() = headers.clone();
                *r.status_mut() = *status;
                return r;
            }
            return StatusCode::CONFLICT.into_response();
        }
    }
    StatusCode::NOT_FOUND.into_response()
}
pub async fn submit<F, Fut>(h: HeaderMap, work: F) -> Response
where
    F: FnOnce(Progress) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Response> + Send + 'static,
{
    let bg = prefer(&h);
    let user = owner(&h);
    if bg && user.is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let slot = match reserve() {
        Ok(s) => s,
        Err(code) => return fail(code, "queue full"),
    };
    let Ok(dir) = tempfile::Builder::new()
        .prefix("job")
        .rand_bytes(24)
        .tempdir()
    else {
        return StatusCode::INSUFFICIENT_STORAGE.into_response();
    };
    let id = dir
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let p = Progress::new();
    let initial = if bg {
        let j = Record {
            owner: user.unwrap(),
            progress: p.clone(),
            created: Instant::now(),
            ended: None,
            result: None,
        };
        let state = state(&id, &j);
        jobs().insert(id.clone(), j);
        Some(state)
    } else {
        None
    };
    let task = async move {
        let _slot = slot;
        let response = match schedule(&id, bg, &p, async {
            tokio::select! {
                biased;
                _=p.cancelled()=>fail(StatusCode::CONFLICT,"cancelled"),
                response=work(p.clone())=>response
            }
        })
        .await
        {
            Ok(r) => r,
            Err(code) => fail(code, "scheduler unavailable or queue timeout"),
        };
        if !bg {
            finish(&p, response.status().is_success());
            return response;
        }
        let (parts, b) = response.into_parts();
        let saved = match to_bytes(b, 96 << 20).await {
            Ok(data) => (parts.status, parts.headers, data),
            Err(_) => (
                StatusCode::INSUFFICIENT_STORAGE,
                HeaderMap::new(),
                Default::default(),
            ),
        };
        let mut map = jobs();
        let saved = if p.is_cancelled() {
            (StatusCode::CONFLICT, HeaderMap::new(), Default::default())
        } else {
            saved
        };
        finish(&p, saved.0.is_success());
        if let Some(j) = map.get_mut(&id) {
            j.ended = Some(Instant::now());
            j.result = Some(saved)
        }
        loop {
            let done = map.iter().filter(|(_, j)| j.result.is_some());
            if done.clone().count() <= 6
                && done
                    .clone()
                    .map(|(_, j)| j.result.as_ref().unwrap().2.len())
                    .sum::<usize>()
                    <= 192 << 20
            {
                break;
            }
            let key = done
                .filter(|(k, _)| **k != id)
                .min_by_key(|(_, j)| j.created)
                .unwrap()
                .0
                .clone();
            map.remove(&key);
        }
        StatusCode::ACCEPTED.into_response()
    };
    if let Some(v) = initial {
        tokio::spawn(task);
        (StatusCode::ACCEPTED, Json(v)).into_response()
    } else {
        task.await
    }
}
