use super::*;
use input::Payload;
use tokio::sync::OwnedSemaphorePermit;

pub(super) struct Job {
    owner: User,
    code: String,
    base: String,
    remote: String,
    view: Value,
    ended: Option<Instant>,
    source: Option<Arc<Source>>,
    _capacity: OwnedSemaphorePermit,
}
// Retries share the same buffer and its quota until the last record expires.
struct Source {
    payload: Payload,
    _memory: Option<OwnedSemaphorePermit>,
}
impl Job {
    pub fn live(&self, ttl: Duration) -> bool {
        self.ended.is_none_or(|end| end.elapsed() < ttl)
    }
    fn visible(&self, app: &App, user: &User) -> bool {
        self.live(app.ttl)
            && self.owner.key == user.key
            && self.owner.auth == user.auth
            && user.service(app, &self.code).is_ok()
    }
}
fn get<'a>(
    jobs: &'a HashMap<String, Job>,
    app: &App,
    user: &User,
    id: &str,
) -> Result<&'a Job, Error> {
    jobs.get(id)
        .filter(|j| j.visible(app, user))
        .ok_or_else(missing)
}
fn remote_error(status: u16) -> Error {
    match status {
        404 => Error(410, 3004, "algorithm result expired"),
        409 => Error(409, 3003, "task already finished or not ready"),
        429 => busy(),
        400 | 422 => Error(status, 1001, "algorithm rejected input"),
        413 => Error(status, 1002, "algorithm input too large"),
        415 => Error(status, 1003, "unsupported algorithm input type"),
        503 => Error(503, 4002, "scheduler unavailable"),
        504 => Error(504, 4003, "algorithm timeout"),
        _ => upstream(),
    }
}
async fn fetch(client: &reqwest::Client, url: &str, user: &User) -> Result<Value, Error> {
    let r = client
        .get(url)
        .header("X-Consumer-Username", &user.key)
        .send()
        .await
        .map_err(|_| upstream())?;
    if !r.status().is_success() {
        return Err(remote_error(r.status().as_u16()));
    }
    r.json().await.map_err(|_| upstream())
}
fn quality(report: &Value) -> Value {
    match report["status"].as_str() {
        Some("accepted") => json!("ACCEPTED"),
        Some("needs_review") => json!("NEEDS_REVIEW"),
        Some("no_match") => json!("NO_MATCH"),
        _ => Value::Null,
    }
}
async fn observe(app: App, id: String, base: String, code: String, remote: String, user: User) {
    let url = format!("{base}/v1/jobs/{remote}");
    let start = Instant::now();
    let mut failures = 0;
    loop {
        let mut status = "RUNNING";
        let mut done = false;
        let mut error = None;
        let mut q = Value::Null;
        let mut v = match fetch(&app.client, &url, &user).await {
            Ok(v) => {
                failures = 0;
                v
            }
            Err(e) => {
                failures += 1;
                if e.0 != 410 && failures < 5 {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
                error = Some(e);
                json!({})
            }
        };
        if start.elapsed() > Duration::from_secs(800) {
            error = Some(remote_error(504))
        }
        if error.is_none() {
            match v["status"].as_str().unwrap_or("") {
                "queued" => status = "QUEUED",
                "running" => {
                    if v["stage"] == "queued" {
                        status = "QUEUED"
                    }
                }
                "cancelled" => {
                    status = "CANCELLED";
                    done = true
                }
                "failed" => {
                    error = Some(remote_error(v["http_status"].as_u64().unwrap_or(422) as u16))
                }
                "completed" | "accepted" | "needs_review" | "no_match" => {
                    status = "SUCCEEDED";
                    done = true;
                    if code == "map-align" {
                        match fetch(&app.client, &format!("{url}/result"), &user).await {
                            Ok(report) => q = quality(&report),
                            Err(e) => error = Some(e),
                        }
                    } else if code == "point-cloud-registration" {
                        q = quality(&v);
                        if v["files_status"] == "failed" {
                            error = Some(upstream())
                        }
                    }
                }
                _ => error = Some(upstream()),
            }
        }
        if let Some(e) = &error {
            done = true;
            status = if e.0 == 504 { "TIMEOUT" } else { "FAILED" };
            v["stage"] = json!("failed");
        }
        {
            let mut jobs = app.jobs.lock().unwrap();
            let Some(job) = jobs.get_mut(&id) else { return };
            let view = &mut job.view;
            view["status"] = json!(status);
            view["stage"] = v["stage"].take();
            view["progress"] = if done {
                json!(100)
            } else {
                v["progress"].take()
            };
            view["queue_position"] = v["queue_position"].take();
            view["quality_status"] = q;
            if done {
                view["finished_at"] = json!(now());
                if let Some(e) = error {
                    view["error"] = json!({"code":e.1,"message":e.2,"http_status":e.0})
                }
                if status == "SUCCEEDED" {
                    view["results"] = json!(format!("/api/v1/tasks/{id}/results"))
                }
                job.ended = Some(Instant::now());
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}
async fn start(
    app: App,
    user: User,
    source: Arc<Source>,
    parent: Option<String>,
    id: String,
) -> Reply {
    let p = &source.payload;
    let service = user.service(&app, &p.code)?;
    let version = if p.code == "workface-split" && p.version.as_deref() == Some("2.0.0") {
        service["algorithm"]["versions"]
            .as_array()
            .and_then(|list| list.iter().find(|x| **x == "2.0.0"))
            .ok_or(Error(400, 2002, "version unavailable"))?
    } else {
        &service["algorithm"]["version"]
    };
    if p.version.as_ref().is_some_and(|v| version != v) {
        return Err(Error(400, 2002, "version unavailable"));
    }
    let capacity = app
        .capacity
        .clone()
        .try_acquire_owned()
        .map_err(|_| busy())?;
    let base = format!("http://{}", service["target"].as_str().unwrap());
    let response = p
        .build(&app, &base)
        .header("Prefer", "respond-async")
        .header("X-Consumer-Username", &user.key)
        .send()
        .await
        .map_err(|_| upstream())?;
    if response.status() != StatusCode::ACCEPTED {
        return Err(remote_error(response.status().as_u16()));
    }
    let v: Value = response.json().await.map_err(|_| upstream())?;
    let remote = v["job_id"]
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .ok_or_else(upstream)?
        .to_string();

    let view = json!({"task_id":id,"algorithm":p.code,"version":version,"status":"QUEUED","stage":"queued","progress":0,
        "quality_status":null,"created_at":now(),"retry_of":parent,"retryable":p.retryable(),"poll":format!("/api/v1/tasks/{id}")});
    let job = Job {
        owner: user.clone(),
        code: p.code.clone(),
        base: base.clone(),
        remote: remote.clone(),
        view: view.clone(),
        ended: None,
        source: p.retryable().then(|| source.clone()),
        _capacity: capacity,
    };
    app.jobs.lock().unwrap().insert(id.clone(), job);
    tokio::spawn(observe(app, id, base, p.code.clone(), remote, user));
    accepted(view)
}

#[utoipa::path(post,path="/api/v1/tasks",summary="提交统一异步任务",responses((status=202,description="任务已受理")))]
pub(super) async fn submit(State(app): State<App>, req: Request) -> Reply {
    accept(app, req, Uuid::new_v4().to_string()).await
}

// Only reachable on the private service network. Serialize retries of one delivery,
// including the interval between upstream acceptance and insertion into jobs.
pub(super) async fn deliver(
    State(app): State<App>,
    Path(key): Path<String>,
    req: Request,
) -> Reply {
    let user = User::read(req.headers())?;
    let id = Uuid::parse_str(&key).map_err(|_| missing())?;
    static LOCKS: std::sync::OnceLock<[tokio::sync::Mutex<()>; 32]> = std::sync::OnceLock::new();
    let locks = LOCKS.get_or_init(|| std::array::from_fn(|_| tokio::sync::Mutex::new(())));
    let _guard = locks[id.as_bytes()[0] as usize % locks.len()].lock().await;
    let key = id.to_string();
    {
        let jobs = app.jobs.lock().unwrap();
        if let Some(job) = jobs.get(&key) {
            if !job.visible(&app, &user) {
                return Err(missing());
            }
            return accepted(job.view.clone());
        }
    }
    accept(app, req, key).await
}
async fn accept(app: App, req: Request, id: String) -> Reply {
    let user = User::read(req.headers())?;
    let _slot = app
        .uploads
        .clone()
        .try_acquire_owned()
        .map_err(|_| busy())?;
    let p = input::read(req).await?;
    let memory = if p.retryable() {
        Some(
            app.memory
                .clone()
                .try_acquire_many_owned(p.size() as u32)
                .map_err(|_| busy())?,
        )
    } else {
        None
    };
    start(
        app,
        user,
        Arc::new(Source {
            payload: p,
            _memory: memory,
        }),
        None,
        id,
    )
    .await
}
#[utoipa::path(get,path="/api/v1/tasks",summary="查询我的任务",params(("algorithm"=Option<String>,Query),("status"=Option<String>,Query),("offset"=Option<usize>,Query),("limit"=Option<usize>,Query)),responses((status=200,description="按创建时间倒序")))]
pub(super) async fn list(
    State(app): State<App>,
    h: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>,
) -> Reply {
    let user = User::read(&h)?;
    let number = |k: &str, d: usize| {
        query
            .get(k)
            .map(|s| s.parse::<usize>())
            .unwrap_or(Ok(d))
            .map_err(|_| Error(400, 1001, "invalid pagination"))
    };
    let (offset, limit) = (number("offset", 0)?, number("limit", 20)?);
    if !(1..=100).contains(&limit) {
        return Err(Error(400, 1001, "limit must be 1..100"));
    }
    let jobs = app.jobs.lock().unwrap();
    let mut items: Vec<_> = jobs
        .values()
        .filter(|j| {
            j.visible(&app, &user)
                && query.get("algorithm").is_none_or(|a| a == &j.code)
                && query.get("status").is_none_or(|s| j.view["status"] == *s)
        })
        .map(|j| &j.view)
        .collect();
    items.sort_by_key(|v| std::cmp::Reverse(v["created_at"].as_str().unwrap_or("")));
    let total = items.len();
    ok(
        json!({"total":total,"offset":offset,"limit":limit,"items":items.into_iter().skip(offset).take(limit).collect::<Vec<_>>()}),
    )
}
#[utoipa::path(get,path="/api/v1/tasks/{id}",summary="查看任务详情",params(("id"=String,Path)),responses((status=200,description="状态与进度")))]
pub(super) async fn detail(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Reply {
    let jobs = app.jobs.lock().unwrap();
    ok(get(&jobs, &app, &User::read(&h)?, &id)?.view.clone())
}
#[utoipa::path(get,path="/api/v1/tasks/{id}/results",summary="获取原始业务结果与文件链接",params(("id"=String,Path)),responses((status=200,description="业务结果")))]
pub(super) async fn results(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Reply {
    let user = User::read(&h)?;
    let (mut v, code, url, remote) = {
        let jobs = app.jobs.lock().unwrap();
        let j = get(&jobs, &app, &user, &id)?;
        if j.view["status"] != "SUCCEEDED" {
            return Err(remote_error(409));
        }
        (
            j.view.clone(),
            j.code.clone(),
            format!("{}/v1/jobs/{}", j.base, j.remote),
            j.remote.clone(),
        )
    };
    if code == "obv-pcd" {
        fetch(&app.client, &url, &user).await?;
        v["files"] = json!({"model.pcd":format!("/api/obv-pcd/v1/jobs/{remote}/result")});
    } else {
        let path = if matches!(
            code.as_str(),
            "map-align" | "workface-split" | "workorder-dispatch"
        ) {
            format!("{url}/result")
        } else {
            url
        };
        let mut report = fetch(&app.client, &path, &user).await?;
        if let Some(files) = report.get_mut("files") {
            v["files"] = files.take();
            report.as_object_mut().unwrap().remove("files");
        }
        v["result"] = report;
    }
    ok(v)
}
#[utoipa::path(post,path="/api/v1/tasks/{id}/cancel",summary="请求停止排队或正在运行的任务",params(("id"=String,Path)),responses((status=202,description="取消已请求，轮询至终态")))]
pub(super) async fn cancel(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Reply {
    let user = User::read(&h)?;
    let url = {
        let jobs = app.jobs.lock().unwrap();
        let j = get(&jobs, &app, &user, &id)?;
        if j.ended.is_some() {
            return Err(remote_error(409));
        }
        format!("{}/internal/jobs/{}/cancel", j.base, j.remote)
    };
    let r = app
        .client
        .post(url)
        .header("X-Consumer-Username", user.key)
        .send()
        .await
        .map_err(|_| upstream())?;
    if !r.status().is_success() {
        return Err(remote_error(r.status().as_u16()));
    }
    accepted(json!({"task_id":id,"cancel_requested":true,"poll":format!("/api/v1/tasks/{id}")}))
}
#[utoipa::path(post,path="/api/v1/tasks/{id}/retry",summary="用保留输入创建新任务",params(("id"=String,Path)),responses((status=202,description="返回新的任务 ID")))]
pub(super) async fn retry(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Reply {
    let user = User::read(&h)?;
    let _slot = app
        .uploads
        .clone()
        .try_acquire_owned()
        .map_err(|_| busy())?;
    let p = {
        let jobs = app.jobs.lock().unwrap();
        let j = get(&jobs, &app, &user, &id)?;
        if j.ended.is_none() {
            return Err(remote_error(409));
        }
        j.source
            .clone()
            .ok_or(Error(409, 3005, "resubmit with fresh BIMBase credentials"))?
    };
    start(app, user, p, Some(id), Uuid::new_v4().to_string()).await
}
#[utoipa::path(delete,path="/api/v1/tasks/{id}",summary="删除已结束的任务记录和重试输入",params(("id"=String,Path)),responses((status=200,description="已删除")))]
pub(super) async fn delete(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> Reply {
    let mut jobs = app.jobs.lock().unwrap();
    if get(&jobs, &app, &User::read(&h)?, &id)?.ended.is_none() {
        return Err(remote_error(409));
    }
    jobs.remove(&id);
    ok(json!({"task_id":id,"deleted":true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn review_is_not_acceptance() {
        assert_eq!(quality(&json!({"status":"needs_review"})), "NEEDS_REVIEW");
        assert_eq!(quality(&json!({"status":"no_match"})), "NO_MATCH");
        assert!(quality(&json!({"status":"completed"})).is_null());
    }
    #[test]
    fn upstream_failures() {
        assert_eq!(remote_error(404).0, 410);
        assert_eq!(remote_error(504).1, 4003);
        assert_eq!(remote_error(500).0, 502);
    }
}
