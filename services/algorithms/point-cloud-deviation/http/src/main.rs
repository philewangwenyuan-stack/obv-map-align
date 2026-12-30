mod inspection;
mod openapi;
use algo_runtime as rt;
use axum::{
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use openapi::spec;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    fs,
    io::AsyncWriteExt,
    time::{sleep, timeout},
};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

const CODE: &str = "point-cloud-deviation";
const MAX: u64 = 128 << 20;
const CHUNK: usize = 8 << 20;
type Error = (StatusCode, &'static str);
type Result<T> = std::result::Result<T, Error>;
const INVALID: Error = (
    StatusCode::BAD_REQUEST,
    "invalid parameters or coordinate declaration",
);
const NONE: Error = (StatusCode::NOT_FOUND, "file, project or task unavailable");
const STORE: Error = (StatusCode::BAD_GATEWAY, "file center unavailable");
const IO: Error = (StatusCode::INSUFFICIENT_STORAGE, "workspace unavailable");
const TIME: Error = (StatusCode::GATEWAY_TIMEOUT, "task timed out");
const CANCEL: Error = (StatusCode::CONFLICT, "cancelled");

#[derive(Serialize, Deserialize, ToSchema, Clone)]
#[serde(default, deny_unknown_fields)]
struct Params {
    /// 筛选下限，毫米，含端点，默认 50。
    min_mm: f64,
    /// 2.0.0 有向设计面检测配置，1.0.0 不使用。
    #[serde(skip_serializing_if = "Option::is_none")]
    inspection: Option<inspection::Inspection>,
    /// 筛选上限，毫米，含端点，默认 500。
    max_mm: f64,
    /// 三维欧氏连通半径，米，默认 0.10。
    radius_m: f64,
    /// 单簇最少点数，默认 20。
    min_points: u32,
    /// 按规模单独导出的簇数，0 至 32，默认 8。
    max_clusters: u32,
    /// 热力图红色饱和距离，毫米，默认 150。
    heat_max_mm: f64,
    /// 建筑 XY 简单多边形，米，可凹，首尾无需重复。空数组不裁剪平面。
    footprint_m: Vec<[f64; 2]>,
    /// 高程下限和上限，米。省略不裁剪高程。
    z_range_m: Option<[f64; 2]>,
    /// 边界两侧缓冲宽度，米，默认 0.10。
    buffer_m: f64,
}
impl Default for Params {
    fn default() -> Self {
        Self {
            min_mm: 50.,
            inspection: None,
            max_mm: 500.,
            radius_m: 0.1,
            min_points: 20,
            max_clusters: 8,
            heat_max_mm: 150.,
            footprint_m: vec![],
            z_range_m: None,
            buffer_m: 0.1,
        }
    }
}
impl Params {
    fn protocol(&self) -> Result<String> {
        let [a, b] = self.z_range_m.unwrap_or([-100000., 100000.]);
        let mut ring = self.footprint_m.clone();
        if ring.len() > 1 && ring.first() == ring.last() {
            ring.pop();
        }
        if !(0.0..=1e9).contains(&self.max_mm)
            || !(0.0..=self.max_mm).contains(&self.min_mm)
            || !(0.001..=100.).contains(&self.radius_m)
            || !(1..=3000000).contains(&self.min_points)
            || self.max_clusters > 32
            || !(0.001..=1e9).contains(&self.heat_max_mm)
            || !(0.0..=100.).contains(&self.buffer_m)
            || a >= b
            || a < -100000.
            || b > 100000.
            || (!ring.is_empty() && !(3..=256).contains(&ring.len()))
            || ring.iter().flatten().any(|v| v.abs() > 100000.)
        {
            return Err(INVALID);
        }
        let mut line = format!(
            "{} {} {} {} {} {} {a} {b} {} {}",
            self.min_mm,
            self.max_mm,
            self.radius_m,
            self.min_points,
            self.max_clusters,
            self.heat_max_mm,
            self.buffer_m,
            ring.len()
        );
        for [x, y] in ring {
            line.push_str(&format!(" {x} {y}"))
        }
        Ok(line)
    }
}
#[derive(Serialize, Deserialize, ToSchema, Clone)]
#[serde(deny_unknown_fields)]
struct Input {
    /// 必须为 point-cloud-deviation。
    algorithm: String,
    /// 输入和成果所在项目 UUID。
    project_id: Uuid,
    /// 参考 BIM 表面采样 PCD 文件 ID。
    reference_file_id: Uuid,
    /// 已变换到同一坐标系的现场 PCD 文件 ID。
    aligned_file_id: Uuid,
    /// 必须确认两份文件同坐标系且单位为米。
    aligned_in_metres: bool,
    /// BIM 面清单 JSON，最多 1 MiB，和内联面二选一
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bim_file_id: Option<Uuid>,
    /// 筛选、聚类和建图边界参数。
    #[serde(default)]
    parameters: Params,
}
#[derive(Clone)]
struct Center {
    http: reqwest::Client,
    url: String,
    token: String,
}
impl Center {
    fn req(&self, m: reqwest::Method, path: &str, user: &str) -> reqwest::RequestBuilder {
        self.http
            .request(m, format!("{}{path}", self.url))
            .bearer_auth(&self.token)
            .header("x-hdm-owner", user)
    }
    async fn send(r: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let v = r.send().await.map_err(|_| STORE)?;
        match v.status().as_u16() {
            200..=299 => Ok(v),
            403 => Err((StatusCode::FORBIDDEN, "project write access required")),
            404 => Err(NONE),
            409 => Err((StatusCode::CONFLICT, "file state or project quota conflict")),
            429 => Err((StatusCode::TOO_MANY_REQUESTS, "file center busy")),
            _ => Err(STORE),
        }
    }
    async fn read(&self, path: &str, user: &str) -> Result<Value> {
        Self::send(self.req(reqwest::Method::GET, path, user))
            .await?
            .json()
            .await
            .map_err(|_| STORE)
    }
    async fn check(&self, user: &str, i: &Input) -> Result<()> {
        for id in [i.reference_file_id, i.aligned_file_id]
            .into_iter()
            .chain(i.bim_file_id)
        {
            let file = self.read(&format!("/files/{id}"), user).await?;
            if file["project"] != i.project_id.to_string() {
                return Err(NONE);
            }
            if file["state"] != "ready" {
                return Err((StatusCode::CONFLICT, "input not ready"));
            }
            if Some(id) == i.bim_file_id && file["size"].as_u64().ok_or(STORE)? > 1 << 20 {
                return Err((StatusCode::PAYLOAD_TOO_LARGE, "BIM manifest exceeds 1 MiB"));
            }
            if file["size"].as_u64().ok_or(STORE)? > MAX {
                return Err((StatusCode::PAYLOAD_TOO_LARGE, "PCD exceeds 128 MiB"));
            }
        }
        let mut offset = 0;
        loop {
            let projects = self
                .read(&format!("/projects?offset={offset}"), user)
                .await?;
            let items = projects["items"].as_array().ok_or(STORE)?;
            if let Some(p) = items.iter().find(|p| p["id"] == i.project_id.to_string()) {
                return if matches!(p["role"].as_str(), Some("editor" | "owner")) {
                    Ok(())
                } else {
                    Err((StatusCode::FORBIDDEN, "project write access required"))
                };
            }
            if items.len() < 100 {
                return Err(NONE);
            }
            offset += 100;
        }
    }
    async fn download(&self, id: Uuid, user: &str, dest: std::path::PathBuf) -> Result<()> {
        let meta = self.read(&format!("/files/{id}"), user).await?;
        let mut res =
            Self::send(self.req(reqwest::Method::GET, &format!("/files/{id}/content"), user))
                .await?;
        let mut f = fs::File::create(dest).await.map_err(|_| IO)?;
        let mut sha = Sha256::new();
        let mut size = 0;
        while let Some(chunk) = res.chunk().await.map_err(|_| STORE)? {
            size += chunk.len() as u64;
            if size > MAX {
                return Err(INVALID);
            }
            sha.update(&chunk);
            f.write_all(&chunk).await.map_err(|_| IO)?;
        }
        f.flush().await.map_err(|_| IO)?;
        if meta["size"] != size || meta["sha256"] != format!("{:x}", sha.finalize()) {
            return Err(STORE);
        }
        Ok(())
    }
    async fn save(
        &self,
        user: &str,
        proj: Uuid,
        name: &str,
        data: Vec<u8>,
        created: &mut Vec<Uuid>,
    ) -> Result<Uuid> {
        let body =
            json!({"name":name,"size":data.len(),"sha256":format!("{:x}",Sha256::digest(&data))});
        let file: Value = Self::send(
            self.req(
                reqwest::Method::POST,
                &format!("/projects/{proj}/files"),
                user,
            )
            .json(&body),
        )
        .await?
        .json()
        .await
        .map_err(|_| STORE)?;
        let id: Uuid = serde_json::from_value(file["id"].clone()).map_err(|_| STORE)?;
        created.push(id);
        for (n, part) in data.chunks(CHUNK).enumerate() {
            let req = self
                .req(
                    reqwest::Method::PUT,
                    &format!("/files/{id}/parts/{}", n + 1),
                    user,
                )
                .header("x-part-sha256", format!("{:x}", Sha256::digest(part)))
                .body(part.to_vec());
            Self::send(req).await?;
        }
        Self::send(self.req(
            reqwest::Method::POST,
            &format!("/files/{id}/complete"),
            user,
        ))
        .await?;
        loop {
            sleep(Duration::from_millis(900)).await;
            let v = self.read(&format!("/files/{id}"), user).await?;
            match v["state"].as_str() {
                Some("ready") => return Ok(id),
                Some("verifying") => {}
                _ => return Err(STORE),
            }
        }
    }
}
struct Job {
    input: Input,
    owner: String,
    project: Uuid,
    progress: rt::Progress,
    result: Option<Result<Value>>,
    ended: Option<Instant>,
}
#[derive(Clone)]
struct App {
    center: Center,
    jobs: Arc<Mutex<HashMap<String, Job>>>,
    active: Arc<tokio::sync::Semaphore>,
}
struct Worker {
    child: tokio::process::Child,
    reader: tokio::io::BufReader<tokio::process::ChildStdout>,
    _live: rt::Live,
    last: Instant,
}
static WORKER: Mutex<Option<Worker>> = Mutex::new(None);
fn start_worker() -> Result<Worker> {
    let mut child = tokio::process::Command::new("/usr/local/bin/deviation")
        .arg("--worker")
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| IO)?;
    let reader = tokio::io::BufReader::new(child.stdout.take().unwrap());
    Ok(Worker {
        child,
        reader,
        _live: rt::Live::new(),
        last: Instant::now(),
    })
}
async fn compute(dir: &std::path::Path, protocol: String) -> Result<Value> {
    use tokio::io::AsyncBufReadExt;
    // Only a fully acknowledged child returns to the slot. Cancellation drops it.
    let mut w = WORKER
        .lock()
        .unwrap()
        .take()
        .map(Ok)
        .unwrap_or_else(start_worker)?;
    let request = format!("{} {protocol}\n", dir.display());
    w.child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(request.as_bytes())
        .await
        .map_err(|_| IO)?;
    let mut response = String::new();
    w.reader.read_line(&mut response).await.map_err(|_| IO)?;
    let report = serde_json::from_str(&response).map_err(|_| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid PCD, footprint, face geometry or worker failure",
        )
    })?;
    w.last = Instant::now();
    WORKER.lock().unwrap().replace(w);
    Ok(report)
}
async fn execute(
    s: &App,
    user: &str,
    id: &str,
    i: &Input,
    p: &rt::Progress,
    created: &mut Vec<Uuid>,
) -> Result<Value> {
    let _permit = s.active.acquire().await.map_err(|_| IO)?;
    let c = &s.center;
    p.set("downloading", 5);
    let dir = tempfile::tempdir().map_err(|_| IO)?;
    c.download(i.reference_file_id, user, dir.path().join("reference"))
        .await?;
    c.download(i.aligned_file_id, user, dir.path().join("scan"))
        .await?;
    let mut protocol = i.parameters.protocol()?;
    if let Some(cfg) = &i.parameters.inspection {
        if let Some(file) = i.bim_file_id {
            let path = dir.path().join("bim.json");
            c.download(file, user, path.clone()).await?;
            let manifest: inspection::Manifest =
                serde_json::from_slice(&fs::read(path).await.map_err(|_| IO)?)
                    .map_err(|_| INVALID)?;
            cfg.append(&manifest.faces, &mut protocol)?;
        } else {
            cfg.append(&cfg.faces, &mut protocol)?;
        }
    }
    let mut report = rt::schedule(id, true, p, async {
        p.set("measuring_and_clustering", 30);
        compute(dir.path(), protocol).await
    })
    .await
    .map_err(|code| (code, "scheduler unavailable or worker timeout"))??;
    report["request"] = json!(i);
    report["task_id"] = json!(id);
    report["version"] = json!("1.0.0");
    report["distance"] = json!("unsigned nearest reference sample, mm");
    if i.parameters.inspection.is_some() {
        report["version"] = json!("2.0.0");
        report["distance"] = json!("signed distance to supported oriented BIM plane, mm");
        report["review_required"] = json!(true);
    }
    c.check(user, i).await?;
    let mut names = vec![];
    let mut entries = fs::read_dir(dir.path()).await.map_err(|_| IO)?;
    while let Some(entry) = entries.next_entry().await.map_err(|_| IO)? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".pcd") {
            names.push(name)
        }
    }
    names.sort();
    let mut files = json!({});
    for (n, name) in names.iter().enumerate() {
        p.set("publishing", 55 + 40 * n / names.len());
        let data = fs::read(dir.path().join(name)).await.map_err(|_| IO)?;
        let file = c
            .save(user, i.project_id, &format!("{id}-{name}"), data, created)
            .await?;
        files[name] = json!(file);
    }
    report["files"] = files;
    p.set("saving_report", 96);
    let report_id = c
        .save(
            user,
            i.project_id,
            &format!("{id}-report.json"),
            serde_json::to_vec(&report).map_err(|_| IO)?,
            created,
        )
        .await?;
    report["report_file_id"] = json!(report_id);
    Ok(report)
}

type Reply = Result<(StatusCode, Json<Value>)>;
fn ok(v: Value) -> Reply {
    Ok((StatusCode::OK, Json(v)))
}
fn user(h: &HeaderMap) -> Result<String> {
    rt::owner(h)
        .filter(|u| u.starts_with("jwt:") && h.get("x-platform-auth").is_some_and(|v| v == "jwt"))
        .ok_or((StatusCode::UNAUTHORIZED, "gateway JWT required"))
}
async fn wrap(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let rid = req
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .map(String::from)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let response = next.run(req).await;
    let status = response.status();
    let data = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap_or_default();
    let (message, value) = if status.is_success() {
        (
            "success".to_owned(),
            serde_json::from_slice(&data).unwrap_or(Value::Null),
        )
    } else {
        (
            if data.len() < 120 {
                String::from_utf8_lossy(&data).to_string()
            } else {
                "invalid request".into()
            },
            Value::Null,
        )
    };
    (status,[("cache-control","no-store")],Json(json!({"code":if status.is_success(){0}else{status.as_u16()},"message":message,"request_id":rid,"timestamp":time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).unwrap(),"data":value}))).into_response()
}

#[utoipa::path(post,path="/api/v1/algorithms/point-cloud-deviation/tasks",summary="从项目文件创建偏差分析任务",request_body=Input,responses((status=202,description="已入队，使用 data.poll 查询"),(status=403,description="需要编辑权限"),(status=404,description="输入不可见"),(status=409,description="文件未就绪"),(status=413,description="单文件超过 128 MiB"),(status=429,description="资源已满")))]
async fn submit(State(s): State<App>, h: HeaderMap, Json(i): Json<Input>) -> Reply {
    accept(s, h, i, Uuid::new_v4()).await
}
async fn deliver(
    State(s): State<App>,
    Path(key): Path<String>,
    h: HeaderMap,
    Json(i): Json<Input>,
) -> Reply {
    accept(s, h, i, Uuid::parse_str(&key).map_err(|_| INVALID)?).await
}
async fn accept(s: App, h: HeaderMap, i: Input, key: Uuid) -> Reply {
    let owner = user(&h)?;
    if i.algorithm != CODE || !i.aligned_in_metres {
        return Err(INVALID);
    }
    let mut line = i.parameters.protocol()?;
    if i.parameters.inspection.is_some() != std::env::var_os("HDM_INSPECTION_V2").is_some() {
        return Err(INVALID);
    }
    match (&i.parameters.inspection, i.bim_file_id) {
        (Some(cfg), None) => cfg.append(&cfg.faces, &mut line)?,
        (Some(cfg), Some(_)) if cfg.faces.is_empty() => {}
        (None, None) => {}
        _ => return Err(INVALID),
    }
    let slot = rt::reserve().map_err(|v| (v, "queue full"))?;
    s.center.check(&owner, &i).await?;
    let id = format!("dev-{key}");
    let progress = rt::Progress::new();
    {
        let mut map = s.jobs.lock().unwrap();
        map.retain(|_, j| j.ended.is_none_or(|t| t.elapsed().as_secs() < 3600));
        if let Some(previous) = map.get(&id) {
            if previous.owner != owner || previous.project != i.project_id {
                return Err(NONE);
            }
            return Ok((StatusCode::ACCEPTED, Json(json!({"task_id":id}))));
        }
        if map.len() >= 256 {
            if let Some(old) = map
                .iter()
                .filter_map(|(k, j)| j.ended.map(|t| (k.clone(), t)))
                .min_by_key(|x| x.1)
            {
                map.remove(&old.0);
            }
        }
        map.insert(
            id.clone(),
            Job {
                owner: owner.clone(),
                project: i.project_id,
                input: i.clone(),
                progress: progress.clone(),
                result: None,
                ended: None,
            },
        );
    }
    let v = json!({"task_id":id,"algorithm":CODE,"status":"QUEUED","poll":format!("/api/v1/tasks/{id}")});
    tokio::spawn(async move {
        let _slot = slot;
        let mut created = vec![];
        let result = tokio::select! {
        biased;
        _=progress.cancelled()=>Err(CANCEL),
        v=timeout(Duration::from_secs(1800),execute(&s,&owner,&id,&i,&progress,&mut created))=>v.unwrap_or(Err(TIME))
        };
        if result.is_err() {
            for file in created {
                let _ = Center::send(s.center.req(
                    reqwest::Method::DELETE,
                    &format!("/files/{file}"),
                    &owner,
                ))
                .await;
            }
        }
        let mut map = s.jobs.lock().unwrap();
        rt::finish(&progress, result.is_ok());
        if let Some(j) = map.get_mut(&id) {
            j.ended = Some(Instant::now());
            j.result = Some(result);
        }
    });
    Ok((StatusCode::ACCEPTED, Json(v)))
}
async fn access(s: &App, h: &HeaderMap, id: &str) -> Result<()> {
    let me = user(h)?;
    let proj = {
        let map = s.jobs.lock().unwrap();
        let j = map
            .get(id)
            .filter(|j| j.owner == me && j.ended.is_none_or(|t| t.elapsed().as_secs() < 3600))
            .ok_or(NONE)?;
        j.project
    };
    s.center
        .read(&format!("/projects/{proj}/files"), &me)
        .await?;
    Ok(())
}
#[utoipa::path(get,path="/api/v1/tasks/{id}",summary="查询偏差任务阶段及结果",params(("id"=String,Path,description="dev- 开头的任务 ID")),responses((status=200,description="状态、进度和结果文件 ID"),(status=404,description="任务不可见或已过期")))]
async fn status(State(s): State<App>, h: HeaderMap, Path(id): Path<String>) -> Reply {
    access(&s, &h, &id).await?;
    let map = s.jobs.lock().unwrap();
    let j = map.get(&id).ok_or(NONE)?;
    let mut v = json!({"task_id":id,"algorithm":CODE,"project_id":j.project});
    j.progress.add(&mut v);
    let state = match &j.result {
        Some(Ok(r)) => {
            v["results"] = r.clone();
            "SUCCEEDED"
        }
        Some(Err((c, m))) => {
            v["error"] = json!({"status":c.as_u16(),"message":m});
            if j.progress.is_cancelled() {
                "CANCELLED"
            } else {
                "FAILED"
            }
        }
        None if v["stage"] == "queued" => "QUEUED",
        None => "RUNNING",
    };
    v["status"] = json!(state);
    ok(v)
}
#[utoipa::path(get,path="/api/v1/tasks/{id}/results",summary="读取统计和项目成果 ID",params(("id"=String,Path)),responses((status=200,description="files 为 PCD 名称到文件 UUID 的映射，report_file_id 为报告 UUID"),(status=409,description="未完成")))]
async fn results(State(s): State<App>, h: HeaderMap, Path(id): Path<String>) -> Reply {
    access(&s, &h, &id).await?;
    let map = s.jobs.lock().unwrap();
    let j = map.get(&id).ok_or(NONE)?;
    ok(j.result
        .clone()
        .ok_or((StatusCode::CONFLICT, "not complete"))??)
}
#[utoipa::path(post,path="/api/v1/tasks/{id}/cancel",summary="取消未结束的偏差任务",params(("id"=String,Path)),responses((status=200,description="已申请取消"),(status=409,description="已结束")))]
async fn cancel(State(s): State<App>, h: HeaderMap, Path(id): Path<String>) -> Reply {
    access(&s, &h, &id).await?;
    let map = s.jobs.lock().unwrap();
    let j = map.get(&id).ok_or(NONE)?;
    if j.result.is_some() {
        return Err((StatusCode::CONFLICT, "task ended"));
    }
    j.progress.cancel();
    ok(json!({"task_id":id,"status":"CANCELLING"}))
}
#[utoipa::path(post,path="/api/v1/tasks/{id}/retry",summary="用原始文件 ID 重新提交已结束的偏差任务",params(("id"=String,Path)),responses((status=202,description="新任务已入队"),(status=409,description="任务尚未结束")))]
async fn retry(State(s): State<App>, h: HeaderMap, Path(id): Path<String>) -> Reply {
    access(&s, &h, &id).await?;
    let input = {
        let map = s.jobs.lock().unwrap();
        let j = map.get(&id).ok_or(NONE)?;
        if j.ended.is_none() {
            return Err((StatusCode::CONFLICT, "task still running"));
        }
        j.input.clone()
    };
    let (status, Json(mut data)) = submit(State(s), h, Json(input)).await?;
    data["retry_of"] = json!(id);
    Ok((status, Json(data)))
}
#[utoipa::path(delete,path="/api/v1/tasks/{id}",summary="删除已结束的任务记录，保留项目文件",params(("id"=String,Path)),responses((status=200,description="记录已清理"),(status=409,description="任务尚未结束")))]
async fn forget(State(s): State<App>, h: HeaderMap, Path(id): Path<String>) -> Reply {
    access(&s, &h, &id).await?;
    let mut map = s.jobs.lock().unwrap();
    if map.get(&id).ok_or(NONE)?.ended.is_none() {
        return Err((StatusCode::CONFLICT, "task still running"));
    }
    map.remove(&id);
    ok(json!({"deleted":true}))
}
async fn describe(h: HeaderMap) -> Reply {
    user(&h)?;
    ok(
        json!({"code":CODE,"version":"1.0.0","title":"点云偏差分析","parameters":Params::default(),"inputs":["reference_file_id","aligned_file_id"],"submit":"/api/v1/algorithms/point-cloud-deviation/tasks","openapi":"/api/v1/algorithms/point-cloud-deviation/openapi.json"}),
    )
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let cfg = rt::init(CODE);
    tokio::spawn(async move {
        loop {
            sleep(Duration::from_secs(5)).await;
            let mut w = WORKER.lock().unwrap();
            if w.as_ref().is_some_and(|x| x.last.elapsed() >= cfg.idle) {
                w.take();
            }
        }
    });
    if let Ok(addr) = std::env::var("DEVIATION_METRICS_BIND") {
        let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
        tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().route("/metrics", get(|| async { rt::metrics() })),
            )
            .await
            .unwrap()
        });
    }
    let token = std::fs::read_to_string("/run/secrets/hdm-token")
        .unwrap()
        .trim()
        .to_owned();
    assert!(!token.is_empty());
    let center = Center {
        url: std::env::var("HDM_CENTER_URL").unwrap(),
        token,
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(180))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
    };
    let app = App {
        center,
        jobs: Default::default(),
        active: Arc::new(tokio::sync::Semaphore::new(1)),
    };
    let router = Router::new()
        .route("/v1/analyze", post(submit))
        .route("/v1/jobs/{id}", get(status).delete(forget))
        .route("/v1/jobs/{id}/result", get(results))
        .route("/v1/jobs/{id}/cancel", post(cancel))
        .route("/v1/jobs/{id}/retry", post(retry))
        .route("/algorithms/point-cloud-deviation", get(describe))
        .route("/algorithms/point-cloud-deviation/tasks", post(submit))
        .route("/internal/tasks/{key}", post(deliver))
        .route("/tasks", post(submit))
        .route("/tasks/{id}", get(status).delete(forget))
        .route("/tasks/{id}/progress", get(status))
        .route("/tasks/{id}/results", get(results))
        .route("/tasks/{id}/cancel", post(cancel))
        .route("/tasks/{id}/retry", post(retry))
        .layer(axum::middleware::from_fn(wrap))
        .route("/algorithms/point-cloud-deviation/openapi.json", get(spec))
        .route("/openapi.json", get(openapi::standalone))
        .route("/health", get(|| async { Json(json!({"status":"ok"})) }))
        .route("/metrics", get(|| async { rt::metrics() }))
        .layer(DefaultBodyLimit::max(
            if std::env::var_os("HDM_INSPECTION_V2").is_some() {
                256 << 10
            } else {
                32768
            },
        ))
        .with_state(app);
    let addr = std::env::var("DEVIATION_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
    axum::serve(tokio::net::TcpListener::bind(addr).await.unwrap(), router)
        .await
        .unwrap();
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranges() {
        let mut p = Params::default();
        assert!(p.protocol().is_ok());
        p.min_mm = 501.;
        assert!(p.protocol().is_err());
        p.min_mm = 0.;
        p.footprint_m = vec![[0., 0.], [1., 1.]];
        assert!(p.protocol().is_err());
    }
    #[test]
    fn identity() {
        let mut h = HeaderMap::new();
        h.insert("x-consumer-username", "jwt:a".parse().unwrap());
        assert!(user(&h).is_err());
        h.insert("x-platform-auth", "jwt".parse().unwrap());
        assert!(user(&h).is_ok());
    }
}
