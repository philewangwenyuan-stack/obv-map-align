mod openapi;
use algo_runtime as rt;
use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use std::{io, process::Stdio};
use tempfile::TempDir;
use tokio::{
    fs,
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{oneshot, Mutex, Semaphore},
    time::timeout,
};

const ROOT: &str = "/api/point-cloud-registration/v1/jobs";
const FILES: [&str; 3] = ["aligned.pcd", "overlay.pcd", "deviation.pcd"];

struct Job {
    owner: String,
    dir: Arc<TempDir>,
    state: Value,
    expires: Instant,
    finished: bool,
    progress: rt::Progress,
}
#[derive(Clone)]
struct App {
    jobs: Arc<Mutex<HashMap<String, Job>>>,
    worker: Arc<Semaphore>,
    idle: Arc<Mutex<Vec<Slot>>>,
    threads: Arc<Vec<usize>>,
}
fn error(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({"error":msg}))).into_response()
}
fn owner(h: &HeaderMap) -> Option<String> {
    let id = h.get("x-consumer-username")?.to_str().ok()?;
    if id.is_empty() {
        return None;
    }
    Some(id.to_owned())
}
// Each slot owns its own process, OpenMP budget, pipes and reference cache.
// Never hold the pool mutex during uploads or solver I/O.
struct Slot {
    id: usize,
    threads: usize,
    solver: Option<Solver>,
    last: Instant,
}
fn thread_plan(workers: &str, threads: &str) -> Result<Vec<usize>, &'static str> {
    let n = workers
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|v| (1..=8).contains(v))
        .ok_or("PCD_WORKERS must be 1..8")?;
    let mut plan = threads
        .split(',')
        .map(|t| {
            t.trim()
                .parse::<usize>()
                .ok()
                .filter(|v| (1..=16).contains(v))
                .ok_or("PCD_THREADS must be 1..16 per worker")
        })
        .collect::<Result<Vec<_>, _>>()?;
    if plan.len() == 1 {
        plan.resize(n, plan[0]);
    }
    if plan.len() != n {
        return Err("PCD_THREADS must be a single count or one count per worker");
    }
    Ok(plan)
}
struct Solver {
    _live: rt::Live,
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}
impl Solver {
    fn start(threads: usize) -> io::Result<Self> {
        let mut child = Command::new("register3d")
            .arg("--worker")
            .env("ALGO_PROGRESS", "1")
            .env("PCD_THREADS", threads.to_string())
            .env("OMP_THREAD_LIMIT", threads.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        Ok(Self {
            _live: rt::Live::new(),
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
        })
    }
    async fn line(&mut self) -> io::Result<String> {
        let mut line = String::new();
        if self.output.read_line(&mut line).await? == 0 {
            return Err(io::Error::other("solver disconnected"));
        }
        Ok(line.trim().to_owned())
    }
    async fn exchange(
        &mut self,
        app: &App,
        dir: &TempDir,
        id: &str,
        progress: &rt::Progress,
        early: Option<oneshot::Sender<Value>>,
    ) -> io::Result<Value> {
        let request = format!("{}\n", dir.path().display());
        self.input.write_all(request.as_bytes()).await?;
        let start = Instant::now();
        let cache = loop {
            match self.line().await?.as_str() {
                "reading" => progress.set("reading", 10),
                "coarse" => progress.set("coarse_registration", 25),
                "refining" => progress.set("fine_registration", 50),
                "validation" => progress.set("validation", 80),
                "pose hit" => break "hit",
                "pose miss" => break "miss",
                "pose off" => break "off",
                "invalid" => {
                    return Ok(json!({"status":"failed","error":"invalid PCD or options"}))
                }
                _ => return Err(io::Error::other("unexpected solver reply")),
            }
        };
        progress.set("writing", 95);
        let mut report: Value =
            serde_json::from_slice(&fs::read(dir.path().join("result.json")).await?)?;
        report["job_id"] = json!(id);
        report["reference_cache"] = json!(cache);
        report["pose_ms"] = json!(start.elapsed().as_millis());
        if let Some(tx) = early {
            if report["status"] != "no_match" {
                report["files_status"] = json!("pending");
                report["poll"] = json!(format!("{ROOT}/{id}"));
                if let Some(job) = app.jobs.lock().await.get_mut(id) {
                    job.state = report.clone();
                }
                let _ = tx.send(report.clone());
            }
        }
        match self.line().await?.as_str() {
            "done" => {}
            "output_error" => {
                report["files_status"] = json!("failed");
                report["error"] = json!("file generation failed");
                return Ok(report);
            }
            _ => return Err(io::Error::other("unexpected file completion")),
        }
        for name in FILES {
            if dir.path().join(name).is_file() {
                report["files"][name] = json!(format!("{ROOT}/{id}/files/{name}"));
            }
        }
        report["files_status"] = json!(if report["files"].is_object() {
            "ready"
        } else {
            "none"
        });
        report["solver_ms"] = json!(start.elapsed().as_millis());
        Ok(report)
    }
}
async fn solve(
    app: &App,
    dir: &TempDir,
    id: &str,
    progress: &rt::Progress,
    early: Option<oneshot::Sender<Value>>,
) -> Value {
    let Some(mut slot) = app.idle.lock().await.pop() else {
        return json!({"status":"failed","error":"no available solver slot"});
    };
    let work = async {
        let mut solver = match slot.solver.take() {
            Some(mut s) => {
                if s.child.try_wait()?.is_none() {
                    s
                } else {
                    Solver::start(slot.threads)?
                }
            }
            _ => Solver::start(slot.threads)?,
        };
        let result = solver.exchange(app, dir, id, progress, early).await?;
        slot.solver = Some(solver);
        Ok::<_, io::Error>(result)
    };
    // A timeout or broken pipe drops only this child. Return its empty slot
    // so the next request can start a replacement with the same thread count.
    // Dropping the solver future kills the child. Always put the empty
    // slot back so cancellation cannot shrink the pool permanently.
    let result = tokio::select! {
        biased;
        _=progress.cancelled()=>Ok(Ok(json!({"status":"cancelled"}))),
        value=timeout(Duration::from_secs(150),work)=>value
    };
    if !matches!(result, Ok(Ok(_))) {
        eprintln!("registration worker {} failed", slot.id);
    }
    slot.last = Instant::now();
    app.idle.lock().await.push(slot);
    match result {
        Ok(Ok(v)) => v,
        Ok(Err(_)) => json!({"status":"failed","error":"worker unavailable"}),
        Err(_) => json!({"status":"failed","http_status":504,"error":"solver timeout"}),
    }
}
/// 求解移动点云到 BIM 参考坐标系的刚体变换。异步时按 poll 查询。needs_review 需要人工复核。
#[utoipa::path(post,path="/v1/align",summary="配准两份 PCD 点云",
 request_body(content=crate::openapi::RegistrationForm,content_type="multipart/form-data"),
 responses((status=200,description="配准质量、位姿和下载地址",body=crate::openapi::RegistrationReport)))]
async fn submit(State(app): State<App>, h: HeaderMap, mut form: Multipart) -> Response {
    let Some(user) = owner(&h) else {
        return error(StatusCode::UNAUTHORIZED, "gateway identity required");
    };
    let Ok(slot) = rt::reserve() else {
        // APISIX may still be forwarding a large request when the pool is
        // full. Consume the bounded body without allocating a job or file
        // so the upstream connection is not reset before it reads the 429.
        while let Some(mut field) = match form.next_field().await {
            Ok(field) => field,
            Err(e) => return e.into_response(),
        } {
            loop {
                match field.chunk().await {
                    Ok(Some(_)) => continue,
                    Ok(None) => break,
                    Err(e) => return e.into_response(),
                }
            }
        }
        return error(StatusCode::TOO_MANY_REQUESTS, "worker busy");
    };
    let Ok(dir) = tempfile::Builder::new()
        .prefix("pcd")
        .rand_bytes(24)
        .tempdir()
    else {
        return error(StatusCode::INSUFFICIENT_STORAGE, "no job directory");
    };
    let mut options = json!({});
    loop {
        let field = match form.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) => return e.into_response(),
        };
        let name = field.name().unwrap_or("").to_string();
        if !matches!(name.as_str(), "reference_pcd" | "moving_pcd" | "options")
            || dir.path().join(&name).exists()
        {
            return error(StatusCode::BAD_REQUEST, "unknown or duplicate field");
        }
        let data = match field.bytes().await {
            Ok(d) => d,
            Err(e) => return e.into_response(),
        };
        if name == "options" {
            if data.len() > 16384 {
                return error(StatusCode::BAD_REQUEST, "options too large");
            }
            options = serde_json::from_slice(&data).unwrap_or(Value::Null);
            if !options.is_object() {
                return error(StatusCode::BAD_REQUEST, "expected JSON object");
            }
        }
        if fs::write(dir.path().join(name), data).await.is_err() {
            return error(StatusCode::INSUFFICIENT_STORAGE, "temporary storage full");
        }
    }
    for key in ["reference_pcd", "moving_pcd"] {
        if !dir.path().join(key).is_file() {
            return error(StatusCode::BAD_REQUEST, "two PCD fields required");
        }
    }
    let id = dir
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let background = options["async"] == true || rt::prefer(&h);
    let progress = rt::Progress::new();
    let running = json!({"stage":"queued","progress":0,"status":"running","job_id":id,"poll":format!("{ROOT}/{id}")});
    let dir = Arc::new(dir);
    {
        let mut jobs = app.jobs.lock().await;
        jobs.retain(|_, j| !j.finished || j.expires > Instant::now());
        jobs.insert(
            id.clone(),
            Job {
                progress: progress.clone(),
                owner: user,
                finished: false,
                dir: dir.clone(),
                state: running.clone(),
                expires: Instant::now() + Duration::from_secs(1200),
            },
        );
    }
    let (tx, rx) = oneshot::channel();
    let defer = options["defer_files"] == true && options["pose_only"] != true;
    let task = tokio::spawn(async move {
        let _slot = slot;
        let mut v = rt::schedule(&id, background, &progress, async {
            let _permit = app.worker.acquire().await.unwrap();
            solve(&app, &dir, &id, &progress, defer.then_some(tx)).await
        })
        .await
        .unwrap_or_else(|code| {
            json!({"status":"failed","http_status":code.as_u16(),"error":"scheduler unavailable or queue timeout"})
        });
        for name in ["reference_pcd", "moving_pcd"] {
            let _ = fs::remove_file(dir.path().join(name)).await;
        }
        // Serialize the final status with cancellation acknowledgement.
        let mut jobs = app.jobs.lock().await;
        if progress.is_cancelled() {
            v = json!({"status":"cancelled"});
        }
        rt::finish(
            &progress,
            v["status"] != "failed" && v["files_status"] != "failed",
        );
        progress.add(&mut v);
        v["job_id"] = json!(id);
        if let Some(j) = jobs.get_mut(&id) {
            j.finished = true;
            j.state = v.clone();
            j.expires = Instant::now() + Duration::from_secs(900);
        }
        // Retain at least one complete wave. Never evict a running job.
        if jobs.values().filter(|j| j.finished).count() > 6.max(app.threads.len()) {
            if let Some(old) = jobs
                .iter()
                .filter(|(_, j)| j.finished)
                .min_by_key(|(_, j)| j.expires)
                .map(|(key, _)| key.clone())
            {
                jobs.remove(&old);
            }
        }
        v
    });
    if background {
        return (StatusCode::ACCEPTED, Json(running)).into_response();
    }
    if defer {
        if let Ok(pose) = rx.await {
            return Json(pose).into_response();
        }
    }
    match task.await {
        Ok(v) if v["status"] == "failed" => (
            StatusCode::from_u16(v["http_status"].as_u64().unwrap_or(422) as u16).unwrap(),
            Json(v),
        )
            .into_response(),
        Ok(v) => Json(v).into_response(),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "job failed"),
    }
}
async fn cancel_job(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> StatusCode {
    let jobs = app.jobs.lock().await;
    match jobs.get(&id) {
        Some(j) if owner(&h).as_ref() == Some(&j.owner) => {
            if j.finished || j.progress.is_cancelled() {
                return StatusCode::CONFLICT;
            }
            j.progress.cancel();
            StatusCode::ACCEPTED
        }
        _ => StatusCode::NOT_FOUND,
    }
}
async fn lookup(app: &App, h: &HeaderMap, id: &str) -> Option<(Value, Arc<TempDir>)> {
    let user = owner(h)?;
    let jobs = app.jobs.lock().await;
    let j = jobs.get(id)?;
    if j.owner != user || j.expires <= Instant::now() {
        return None;
    }
    let mut v = j.state.clone();
    j.progress.add(&mut v);
    Some((v, j.dir.clone()))
}
#[utoipa::path(get,path="/v1/jobs/{id}",summary="查询点云配准进度与结果",
 params(("id"=String,Path,description="提交时返回的 job_id")),
 responses((status=200,description="排队时 status 仍为 running，查看 stage",body=crate::openapi::RegistrationReport),(status=404,description="任务不存在、过期或不属于当前用户")))]
async fn status(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Response {
    match lookup(&app, &h, &id).await {
        Some((v, _)) => Json(v).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
#[utoipa::path(get,path="/v1/jobs/{id}/files/{name}",summary="下载配准点云、叠加点云或偏差点云",
 params(("id"=String,Path,description="任务 ID"),("name"=String,Path,description="aligned.pcd、overlay.pcd 或 deviation.pcd")),
 responses((status=200,description="二进制 PCD 文件",body=Vec<u8>,content_type="application/octet-stream"),(status=404,description="文件未就绪、过期或无权访问")))]
async fn download(
    State(app): State<App>,
    h: HeaderMap,
    Path((id, name)): Path<(String, String)>,
) -> Response {
    if let Some((v, dir)) = lookup(&app, &h, &id).await {
        if FILES.contains(&name.as_str()) && v["files"][&name].is_string() {
            if let Ok(bytes) = fs::read(dir.path().join(&name)).await {
                return (
                    [
                        ("Content-Type", "application/octet-stream".to_owned()),
                        (
                            "Content-Disposition",
                            format!("attachment; filename=\"{name}\""),
                        ),
                        ("Cache-Control", "no-store".to_owned()),
                    ],
                    bytes,
                )
                    .into_response();
            }
        }
    }
    StatusCode::NOT_FOUND.into_response()
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let c = rt::init("point-cloud-registration");
    let threads = thread_plan(
        &c.max.to_string(),
        &std::env::var("PCD_THREADS")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| c.threads.to_string()),
    )
    .unwrap_or_else(|err| panic!("Invalid worker configuration: {err}"));
    let n = threads.len();
    eprintln!("Registration pool: {n} workers, threads={threads:?}");
    let slots = threads
        .iter()
        .enumerate()
        .rev()
        .map(|(i, &count)| Slot {
            id: i + 1,
            threads: count,
            last: Instant::now(),
            solver: if i < c.min {
                Some(Solver::start(count).unwrap())
            } else {
                None
            },
        })
        .collect();
    let app = App {
        idle: Arc::new(Mutex::new(slots)),
        jobs: Default::default(),
        threads: Arc::new(threads),
        worker: Arc::new(Semaphore::new(n)),
    };
    let cleanup = app.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            for slot in cleanup.idle.lock().await.iter_mut() {
                if slot
                    .solver
                    .as_mut()
                    .is_some_and(|s| !matches!(s.child.try_wait(), Ok(None)))
                    || (slot.id > c.min && slot.last.elapsed() >= c.idle)
                {
                    slot.solver = None;
                }
                if slot.id <= c.min && slot.solver.is_none() {
                    slot.solver = Solver::start(slot.threads).ok();
                }
            }
            cleanup
                .jobs
                .lock()
                .await
                .retain(|_, j| !j.finished || j.expires > Instant::now());
        }
    });
    let router=Router::new().route("/internal/jobs/{id}/cancel",axum::routing::post(cancel_job)).route("/openapi.json",axum::routing::get(openapi::spec)).route("/metrics",get(||async{rt::metrics()})).route("/health",get(|State(a):State<App>|async move{Json(json!({"status":"ok","workers":a.threads.len(),"threads":a.threads.as_slice(),"available":a.worker.available_permits()}))}))
        .route("/v1/align",post(submit)).route("/v1/jobs/{id}",get(status))
        .route("/v1/jobs/{id}/files/{name}",get(download))
        .layer(DefaultBodyLimit::max(32*1024*1024)).with_state(app);
    let listener = tokio::net::TcpListener::bind("0.0.0.0:8080").await.unwrap();
    axum::serve(listener, router).await.unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn budgets() {
        assert_eq!(thread_plan("2", "4").unwrap(), vec![4, 4]);
        assert_eq!(thread_plan("3", "4,8,2").unwrap(), vec![4, 8, 2]);
        for (n, t) in [
            ("0", "4"),
            ("9", "2"),
            ("2", "1,2,3"),
            ("2", "0"),
            ("1", "17"),
            ("1", ""),
        ] {
            assert!(thread_plan(n, t).is_err());
        }
    }
}
