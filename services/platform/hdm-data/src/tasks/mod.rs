use super::*;
use axum::extract::Query;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use utoipa::{OpenApi, ToSchema};
mod cleanup;
mod spec;
mod worker;
#[derive(Clone)]
struct App {
    db: PgPool,
    http: reqwest::Client,
    token: String,
    center: String,
    adapter: String,
    dev: String,
    inspection: String,
    bim: String,
    reg: String,
}
type ErrCode = StatusCode;
type Res<T> = Result<T, ErrCode>;
type Reply = Res<(StatusCode, Json<Value>)>;
type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;
const BAD: ErrCode = StatusCode::BAD_REQUEST;
const MISS: ErrCode = StatusCode::NOT_FOUND;
const CONFLICT: ErrCode = StatusCode::CONFLICT;
const BUSY: ErrCode = StatusCode::SERVICE_UNAVAILABLE;
const LARGE: ErrCode = StatusCode::PAYLOAD_TOO_LARGE;
const INVALID: ErrCode = StatusCode::UNPROCESSABLE_ENTITY;
fn db(e: sqlx::Error) -> ErrCode {
    eprintln!(
        "task db error {:?}",
        e.as_database_error().and_then(|x| x.code())
    );
    BUSY
}
fn ok(v: Value) -> Reply {
    Ok((StatusCode::OK, Json(json!({"data":v}))))
}
fn user(h: &HeaderMap) -> Res<&str> {
    h.get("x-consumer-username")
        .and_then(|x| x.to_str().ok())
        .filter(|s| {
            s.starts_with("jwt:")
                && s.len() > 4
                && s.len() <= 160
                && h.get("x-platform-auth").is_some_and(|x| x == "jwt")
        })
        .ok_or(StatusCode::UNAUTHORIZED)
}
async fn writer(tx: &mut Tx<'_>, p: Uuid, u: &str) -> Res<()> {
    let role:String=sqlx::query_scalar("SELECT role FROM hdm.members m JOIN hdm.projects p ON p.id=m.project WHERE project=$1 AND principal=$2 FOR UPDATE OF p,m").bind(p).bind(u).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(MISS)?;
    if role == "viewer" {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(())
}
async fn ready(tx: &mut Tx<'_>, p: Uuid, f: Uuid) -> Res<(String, i64)> {
    sqlx::query_as("SELECT sha256,size_bytes FROM hdm.project_files WHERE id=$1 AND project=$2 AND state='ready' FOR SHARE").bind(f).bind(p).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(MISS)
}
async fn event(tx: &mut Tx<'_>, id: Uuid, e: &str) -> Res<()> {
    sqlx::query("INSERT INTO hdm.task_events(id,task,event) VALUES($1,$2,$3)")
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(e)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    Ok(())
}
#[derive(Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct Submit {
    /// 文件中心项目 UUID
    project_id: Uuid,
    /// 算法清单代码
    algorithm: String,
    /// 缺省取当前默认版本
    version: Option<String>,
    /// 输入槽名到同项目文件 UUID
    #[serde(default)]
    inputs: BTreeMap<String, Uuid>,
    /// 输入槽名到数据集版本 UUID，不能与 inputs 重复
    #[serde(default)]
    dataset_versions: BTreeMap<String, Uuid>,
    /// 业务参数，禁止凭据
    #[serde(default)]
    parameters: BTreeMap<String, Value>,
    /// 偏差分析须确认已配准且单位为米
    #[serde(default)]
    aligned_in_metres: bool,
    /// 0 到 9，越大越优先，默认 0
    #[serde(default)]
    priority: i16,
}
fn safe(v: &Value) -> bool {
    match v {
        Value::Object(m) => m.iter().all(|(k, v)| {
            ![
                "token",
                "authorization",
                "password",
                "secret",
                "credential",
                "api_key",
                "signature",
            ]
            .iter()
            .any(|x| k.to_lowercase().contains(x))
                && safe(v)
        }),
        Value::Array(a) => a.iter().all(safe),
        Value::String(s) => !s.to_lowercase().contains("bearer ") && !s.contains("://"),
        _ => true,
    }
}
const DEV: &str = "point-cloud-deviation";
const SPATIAL: &str = "point-cloud-spatial";
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Spatial {
    #[serde(default)]
    lod: u8,
    #[serde(default = "default_tile")]
    tile_m: u8,
    roi: Option<[f64; 6]>,
}
fn default_tile() -> u8 {
    16
}
impl Spatial {
    fn parse(i: &Submit) -> Res<Self> {
        let p: Self = serde_json::from_value(json!(i.parameters)).map_err(|_| BAD)?;
        if p.lod > 3
            || !matches!(p.tile_m, 4 | 8 | 16 | 32 | 64)
            || p.roi.is_some_and(|a| {
                a.iter().any(|x| !x.is_finite() || x.abs() > 1e7)
                    || (0..3).any(|j| a[j] >= a[j + 3])
            })
        {
            return Err(BAD);
        }
        Ok(p)
    }
}
fn validate(i: &mut Submit) -> Res<()> {
    let inspection = i.algorithm == DEV && i.version.as_deref() == Some("2.0.0");
    let manifest =
        i.inputs.contains_key("bim_file_id") || i.dataset_versions.contains_key("bim_file_id");
    if inspection {
        let cfg = i
            .parameters
            .get("inspection")
            .and_then(Value::as_object)
            .ok_or(BAD)?;
        if manifest == cfg.contains_key("faces") {
            return Err(BAD);
        }
    } else if i.parameters.contains_key("inspection") || manifest {
        return Err(BAD);
    }
    let (slots, params): (&[&str], &[&str]) = match i.algorithm.as_str() {
        SPATIAL => {
            Spatial::parse(i)?;
            (&["cloud"], &["lod", "tile_m", "roi"])
        }
        "workface-split" | "workorder-dispatch" => (&["request"], &[]),
        "obv-pcd" => (&["model"], &["resolution_m"]),
        "point-cloud-registration" => (
            &["reference_pcd", "moving_pcd"],
            &[
                "mode",
                "inlier_distance_m",
                "voxel_size_m",
                "structure_weights",
                "output",
                "pose_only",
                "gravity_aligned",
                "partial_overlap",
                "coarse_method",
                "fine_method",
            ],
        ),
        "map-align" => (
            &[
                "reference_pgm",
                "moving_pgm",
                "reference_yaml",
                "moving_yaml",
            ],
            &[
                "mode",
                "reference_grid_pose_in_obv",
                "reference_slam_origin_in_obv",
                "moving_grid_pose_in_obv",
                "moving_slam_origin_in_obv",
            ],
        ),
        DEV if i.aligned_in_metres => (
            if manifest {
                &["reference_file_id", "aligned_file_id", "bim_file_id"]
            } else {
                &["reference_file_id", "aligned_file_id"]
            },
            &[
                "min_mm",
                "max_mm",
                "radius_m",
                "min_points",
                "max_clusters",
                "heat_max_mm",
                "footprint_m",
                "z_range_m",
                "buffer_m",
                "inspection",
            ],
        ),
        _ => return Err(BAD),
    };
    let ver = if inspection || i.algorithm == "map-align" {
        "2.0.0"
    } else {
        "1.0.0"
    };
    let v = i.version.get_or_insert_with(|| ver.into());
    if (v != ver && !(i.algorithm == "workface-split" && v == "2.0.0"))
        || !(0..=9).contains(&i.priority)
        || i.inputs.len() + i.dataset_versions.len() != slots.len()
        || slots
            .iter()
            .any(|k| i.inputs.contains_key(*k) == i.dataset_versions.contains_key(*k))
        || i.parameters.keys().any(|k| !params.contains(&k.as_str()))
        || !safe(&json!(i.parameters))
    {
        return Err(BAD);
    }
    Ok(())
}
#[utoipa::path(post,path="/api/v2/tasks",summary="按文件或数据集版本提交持久任务",params(("Idempotency-Key"=String,Header,description="项目内调用者幂等键，1 至 100 字符")),request_body=Submit,responses((status=202,description="已持久化，按 data.poll 轮询"),(status=409,description="同键不同输入")))]
async fn submit(State(a): State<App>, h: HeaderMap, Json(mut i): Json<Submit>) -> Reply {
    let u = user(&h)?;
    validate(&mut i)?;
    if i.algorithm == SPATIAL && std::env::var("HDM_SPATIAL_ROLE").as_deref() != Ok("api") {
        return Err(BUSY);
    }
    // Only accept inspection on the bridge when the active executor supports it.
    if i.algorithm == DEV
        && i.version.as_deref() == Some("2.0.0")
        && std::env::var_os("HDM_TASK_BRIDGE").is_some()
        && std::env::var("HDM_BRIDGE_INSPECTION").as_deref() != Ok("1")
    {
        return Err(BUSY);
    }
    let key = h
        .get("idempotency-key")
        .and_then(|s| s.to_str().ok())
        .filter(|s| !s.trim().is_empty() && s.len() <= 100)
        .ok_or(BAD)?;
    let mut tx = a.db.begin().await.map_err(db)?;
    let p = i.project_id;
    writer(&mut tx, p, u).await?;
    let mut files = i.inputs.clone();
    let mut frame = None;
    for (name, version) in &i.dataset_versions {
        let (f,coord,unit):(Uuid,String,String)=sqlx::query_as("SELECT v.file_id,d.frame,d.unit FROM hdm.dataset_versions v JOIN hdm.datasets d ON d.id=v.dataset WHERE v.id=$1 AND d.project=$2").bind(version).bind(p).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(MISS)?;
        if i.algorithm.starts_with("point-cloud-") && unit != "m" {
            return Err(BAD);
        }
        if i.algorithm == DEV && frame.replace(coord.clone()).is_some_and(|s| s != coord) {
            return Err(BAD);
        }
        files.insert(name.clone(), f);
    }
    let spec = json!(i).to_string();
    let inserted:Option<Uuid>=sqlx::query_scalar("INSERT INTO hdm.tasks(id,project,principal,idem,spec,priority) VALUES($1,$2,$3,$4,$5::jsonb,$6) ON CONFLICT(project,principal,idem) DO NOTHING RETURNING id").bind(Uuid::new_v4()).bind(p).bind(u).bind(key).bind(&spec).bind(i.priority).fetch_optional(&mut *tx).await.map_err(db)?;
    let id = if let Some(id) = inserted {
        let mut total = 0;
        for (k, f) in files {
            let (hash, size) = ready(&mut tx, p, f).await?;
            if k == "bim_file_id" && size > 1 << 20 {
                return Err(LARGE);
            }
            total += size;
            if i.algorithm == SPATIAL {
                if size > 2_i64 << 30 {
                    return Err(LARGE);
                }
            } else if size > 128 << 20
                || (i.algorithm != DEV && total > 31 << 20)
                || (k == "request" && size > 4 << 20)
            {
                return Err(LARGE);
            }
            sqlx::query("INSERT INTO hdm.task_inputs VALUES($1,$2,$3,$4)")
                .bind(id)
                .bind(k)
                .bind(f)
                .bind(hash)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
        }
        event(&mut tx, id, "SUBMITTED").await?;
        id
    } else {
        sqlx::query_scalar::<_,Uuid>("SELECT id FROM hdm.tasks WHERE project=$1 AND principal=$2 AND idem=$3 AND spec=$4::jsonb").bind(p).bind(u).bind(key).bind(spec).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(CONFLICT)?
    };
    tx.commit().await.map_err(db)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(
            json!({"data":{"task_id":id,"poll":format!("/api/v2/tasks/{id}"),"replayed":inserted.is_none()}}),
        ),
    ))
}
#[derive(Deserialize)]
struct Filter {
    project_id: Option<Uuid>,
    algorithm: Option<String>,
    status: Option<String>,
    offset: Option<u32>,
    limit: Option<u16>,
}
fn parse(s: String) -> Res<Value> {
    serde_json::from_str(&s).map_err(|_| BUSY)
}
const VIEW:&str="jsonb_build_object('task_id',t.id,'project_id',t.project,'algorithm',spec->>'algorithm','version',spec->>'version','status',status,'attempt',attempt,'stage',stage,'progress',progress,'priority',priority,'quality_status',quality,'cancel_requested',cancelled,'created_at',created_at,'finished_at',finished_at,'error_code',error_code)";
const VISIBLE:&str=" FROM hdm.tasks t WHERE t.principal=$1 AND EXISTS(SELECT FROM hdm.members m WHERE m.project=t.project AND m.principal=t.principal)";
#[utoipa::path(get,path="/api/v2/tasks",summary="查询我在当前有权访问的项目下的持久任务",params(("project_id"=Option<Uuid>,Query,description="项目"),("algorithm"=Option<String>,Query,description="算法"),("status"=Option<String>,Query,description="状态"),("limit"=Option<u16>,Query,description="1 至 100，默认 20"),("offset"=Option<u32>,Query,description="跳过条数，默认 0")),responses((status=200,description="按创建时间倒序")))]
async fn list(State(a): State<App>, h: HeaderMap, Query(q): Query<Filter>) -> Reply {
    let n = q.limit.unwrap_or(20);
    if !(1..=100).contains(&n) {
        return Err(BAD);
    }
    let sql=format!("SELECT {VIEW}::text {VISIBLE} AND ($2::uuid IS NULL OR project=$2) AND ($3::text IS NULL OR spec->>'algorithm'=$3) AND ($4::text IS NULL OR status=$4) ORDER BY created_at DESC,id LIMIT $5 OFFSET $6");
    let items = sqlx::query_scalar::<_, String>(&sql)
        .bind(user(&h)?)
        .bind(q.project_id)
        .bind(q.algorithm)
        .bind(q.status)
        .bind(i64::from(n))
        .bind(i64::from(q.offset.unwrap_or(0)))
        .fetch_all(&a.db)
        .await
        .map_err(db)?
        .into_iter()
        .map(parse)
        .collect::<Res<Vec<_>>>()?;
    ok(json!({"items":items}))
}
#[utoipa::path(get,path="/api/v2/tasks/{id}",summary="进度、输入快照、尝试与审计事件",params(("id"=Uuid,Path,description="任务 UUID")),responses((status=200,description="可追溯详情")))]
async fn detail(State(a): State<App>, h: HeaderMap, Path(id): Path<Uuid>) -> Reply {
    let sql=format!("SELECT ({VIEW}||jsonb_build_object('spec',spec,'inputs',(SELECT jsonb_object_agg(name,jsonb_build_object('file_id',file_id,'sha256',sha256)) FROM hdm.task_inputs WHERE task=t.id),'events',(SELECT jsonb_agg(jsonb_build_object('event',event,'at',occurred_at) ORDER BY occurred_at) FROM hdm.task_events WHERE task=t.id),'attempts',(SELECT jsonb_agg(to_jsonb(x) ORDER BY x.attempt) FROM hdm.task_attempts x WHERE task=t.id)))::text {VISIBLE} AND id=$2");
    ok(parse(
        sqlx::query_scalar(&sql)
            .bind(user(&h)?)
            .bind(id)
            .fetch_optional(&a.db)
            .await
            .map_err(db)?
            .ok_or(MISS)?,
    )?)
}
#[utoipa::path(get,path="/api/v2/tasks/{id}/results",summary="获取已发布成果文件 ID",params(("id"=Uuid,Path,description="任务 UUID")),responses((status=200,description="文件 ID、摘要与质量结论"),(status=409,description="未成功")))]
async fn results(State(a): State<App>, h: HeaderMap, Path(id): Path<Uuid>) -> Reply {
    let sql = format!("SELECT result::text {VISIBLE} AND id=$2");
    ok(parse(
        sqlx::query_scalar::<_, Option<String>>(&sql)
            .bind(user(&h)?)
            .bind(id)
            .fetch_optional(&a.db)
            .await
            .map_err(db)?
            .ok_or(MISS)?
            .ok_or(CONFLICT)?,
    )?)
}
async fn change(a: App, h: HeaderMap, id: Uuid, retry: bool) -> Reply {
    let u = user(&h)?;
    let mut tx = a.db.begin().await.map_err(db)?;
    let p = sqlx::query_scalar(&format!("SELECT project {VISIBLE} AND id=$2"))
        .bind(u)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .ok_or(MISS)?;
    writer(&mut tx, p, u).await?;
    if retry {
        let files: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT file_id,sha256 FROM hdm.task_inputs WHERE task=$1 ORDER BY file_id",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?;
        for (f, sha) in files {
            let (actual, _) =
                ready(&mut tx, p, f)
                    .await
                    .map_err(|e| if e == MISS { CONFLICT } else { e })?;
            if sha != actual {
                return Err(CONFLICT);
            }
        }
    }
    let sql = if retry {
        "UPDATE hdm.tasks SET status='QUEUED',cancelled=false,dispatch_id=NULL,failures=0,remote=NULL,stage='queued',progress=0,due=now(),error_code=NULL,finished_at=NULL WHERE id=$1 AND status IN ('FAILED','CANCELLED')"
    } else {
        "UPDATE hdm.tasks SET cancelled=true,status=CASE WHEN status='QUEUED' AND remote IS NULL AND dispatch_id IS NULL THEN 'CANCELLED' ELSE status END,stage=CASE WHEN status='QUEUED' AND remote IS NULL AND dispatch_id IS NULL THEN 'cancelled' ELSE 'cancelling' END,finished_at=CASE WHEN status='QUEUED' AND remote IS NULL AND dispatch_id IS NULL THEN now() END WHERE id=$1 AND status IN ('RUNNING','QUEUED') AND NOT cancelled"
    };
    if sqlx::query(sql)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db)?
        .rows_affected()
        == 0
    {
        return Err(CONFLICT);
    }
    event(
        &mut tx,
        id,
        if retry { "RETRY" } else { "CANCEL_REQUESTED" },
    )
    .await?;
    tx.commit().await.map_err(db)?;
    ok(json!({"task_id":id}))
}
#[utoipa::path(post,path="/api/v2/tasks/{id}/cancel",summary="请求取消",params(("id"=Uuid,Path,description="任务 UUID")),responses((status=200,description="轮询至终态")))]
async fn cancel(State(a): State<App>, h: HeaderMap, Path(id): Path<Uuid>) -> Reply {
    change(a, h, id, false).await
}
#[utoipa::path(post,path="/api/v2/tasks/{id}/retry",summary="失败或取消后重新排队",params(("id"=Uuid,Path,description="任务 UUID")),responses((status=200,description="沿用原任务 ID")))]
async fn retry(State(a): State<App>, h: HeaderMap, Path(id): Path<Uuid>) -> Reply {
    change(a, h, id, true).await
}
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct Dataset {
    /// 项目 UUID
    project_id: Uuid,
    /// 项目内唯一名称
    name: String,
    /// 类型，例如 point-cloud、map、planning、bim
    kind: String,
    /// 坐标系或业务标识
    frame: String,
    /// 单位，点云使用 m
    unit: String,
    /// 同项目 ready 文件
    file_id: Uuid,
}
#[utoipa::path(post,path="/api/v2/datasets",summary="创建数据集或向同名数据集追加不可变版本",request_body=Dataset,responses((status=200,description="数据集及版本 ID，同文件复用已有版本")))]
async fn register(State(a): State<App>, h: HeaderMap, Json(d): Json<Dataset>) -> Reply {
    let u = user(&h)?;
    let p = d.project_id;
    if [&d.name, &d.kind, &d.frame, &d.unit]
        .iter()
        .any(|s| s.trim().is_empty() || s.len() > 160)
    {
        return Err(BAD);
    }
    let mut tx = a.db.begin().await.map_err(db)?;
    writer(&mut tx, p, u).await?;
    let (sha, _) = ready(&mut tx, p, d.file_id).await?;
    sqlx::query("INSERT INTO hdm.datasets(id,project,name,kind,frame,unit) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(project,name) DO NOTHING").bind(Uuid::new_v4()).bind(p).bind(&d.name).bind(&d.kind).bind(&d.frame).bind(&d.unit).execute(&mut *tx).await.map_err(db)?;
    let id:Uuid=sqlx::query_scalar("SELECT id FROM hdm.datasets WHERE project=$1 AND name=$2 AND kind=$3 AND frame=$4 AND unit=$5").bind(p).bind(d.name).bind(d.kind).bind(d.frame).bind(d.unit).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(CONFLICT)?;
    sqlx::query("INSERT INTO hdm.dataset_versions(id,dataset,revision,file_id,sha256,author) SELECT $1,$2,coalesce(max(revision),0)+1,$3,$4,$5 FROM hdm.dataset_versions WHERE dataset=$2 ON CONFLICT(dataset,file_id) DO NOTHING").bind(Uuid::new_v4()).bind(id).bind(d.file_id).bind(sha).bind(u).execute(&mut *tx).await.map_err(db)?;
    let (v, n): (Uuid, i32) = sqlx::query_as(
        "SELECT id,revision FROM hdm.dataset_versions WHERE dataset=$1 AND file_id=$2",
    )
    .bind(id)
    .bind(d.file_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    tx.commit().await.map_err(db)?;
    ok(json!({"dataset_id":id,"version_id":v,"revision":n}))
}
#[derive(Deserialize)]
struct Catalog {
    project_id: Uuid,
    dataset_id: Option<Uuid>,
    offset: Option<u32>,
}
#[utoipa::path(get,path="/api/v2/datasets",summary="查看版本及原文件可用性",params(("project_id"=Uuid,Query,description="项目 UUID"),("dataset_id"=Option<Uuid>,Query,description="指定数据集"),("offset"=Option<u32>,Query,description="跳过条数，每页 100 版本")),responses((status=200,description="版本列表")))]
async fn datasets(State(a): State<App>, h: HeaderMap, Query(q): Query<Catalog>) -> Reply {
    let items=sqlx::query_scalar::<_,String>("SELECT jsonb_build_object('dataset_id',d.id,'name',d.name,'kind',kind,'frame',frame,'unit',unit,'version_id',v.id,'revision',revision,'file_id',v.file_id,'sha256',v.sha256,'created_at',v.created_at,'available',EXISTS(SELECT FROM hdm.project_files f WHERE f.id=v.file_id AND f.project=d.project AND f.state='ready'))::text FROM hdm.datasets d JOIN hdm.dataset_versions v ON d.id=v.dataset JOIN hdm.members m ON m.project=d.project WHERE d.project=$1 AND m.principal=$2 AND ($3::uuid IS NULL OR d.id=$3) ORDER BY v.created_at DESC,v.id LIMIT 100 OFFSET $4").bind(q.project_id).bind(user(&h)?).bind(q.dataset_id).bind(i64::from(q.offset.unwrap_or(0))).fetch_all(&a.db).await.map_err(db)?.into_iter().map(parse).collect::<Res<Vec<_>>>()?;
    ok(json!({"items":items}))
}
pub(super) async fn serve(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    sqlx::query("SELECT id FROM hdm.tasks LIMIT 0")
        .execute(&pool)
        .await?;
    let a = App {
        db: pool,
        http: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(100))
            .build()?,
        token: secret("token"),
        center: setting("HDM_CENTER_URL"),
        adapter: setting("HDM_ADAPTER_URL"),
        dev: setting("HDM_DEV_URL"),
        inspection: setting("HDM_INSPECTION_URL"),
        bim: setting("HDM_BIM_URL"),
        reg: setting("HDM_REG_URL"),
    };
    if worker::spatial_worker() {
        worker::run(a).await;
        return Ok(());
    }
    let listener = tokio::net::TcpListener::bind(setting("HDM_TASK_BIND")).await?;
    if std::env::var_os("HDM_TASK_BRIDGE").is_none() {
        tokio::spawn(cleanup::run(a.clone()));
        for _ in 0..2 {
            tokio::spawn(worker::run(a.clone()));
        }
    }
    let app = Router::new()
        .route("/tasks", post(submit).get(list))
        .route("/tasks/{id}", get(detail))
        .route("/tasks/{id}/results", get(results))
        .route("/tasks/{id}/cancel", post(cancel))
        .route("/tasks/{id}/retry", post(retry))
        .route("/datasets", post(register).get(datasets))
        .route("/openapi.json", get(spec::spec))
        .route("/health", get(|| async { "ok" }))
        .layer(DefaultBodyLimit::max(128 << 10))
        .with_state(a);
    axum::serve(listener, app).await?;
    Ok(())
}
