use super::*;
#[path = "center_lifecycle.rs"]
mod lifecycle;
use axum::{
    body::Body,
    extract::Query,
    routing::{delete, put},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Postgres, Transaction};

const LIMIT: i64 = 64 << 30;
const PROJECT_LIMIT: i64 = 100 << 30;
const PART: i64 = MAX as i64;
const COLUMNS: &str = "f.id,f.project,f.uploader,f.name,f.size_bytes,f.sha256,f.state,m.role";
type Tx<'a> = Transaction<'a, Postgres>;
type Reply = Result<Json<Value>, Problem>;

#[derive(Debug)]
struct Problem(StatusCode, &'static str);
impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(json!({"code":self.0.as_u16(),"message":self.1})),
        )
            .into_response()
    }
}
impl From<sqlx::Error> for Problem {
    fn from(e: sqlx::Error) -> Self {
        eprintln!(
            "file center database error {:?}",
            e.as_database_error().and_then(|v| v.code())
        );
        Problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "database temporarily unavailable",
        )
    }
}
impl From<Failure> for Problem {
    fn from(_: Failure) -> Self {
        Problem(StatusCode::BAD_GATEWAY, "object store error")
    }
}
const INVALID: Problem = Problem(
    StatusCode::BAD_REQUEST,
    "invalid name, size, part or digest",
);
const MISSING: Problem = Problem(StatusCode::NOT_FOUND, "not found");
const DENIED: Problem = Problem(StatusCode::FORBIDDEN, "insufficient project permission");
const CONFLICT: Problem = Problem(StatusCode::CONFLICT, "upload state or part conflict");
const QUOTA: Problem = Problem(StatusCode::CONFLICT, "capacity reached");
const HASH: Problem = Problem(StatusCode::UNPROCESSABLE_ENTITY, "part checksum mismatch");

fn actor(h: &HeaderMap) -> &str {
    owner(h).expect("guard checked owner")
}
fn valid_name(v: &str, max: usize) -> bool {
    !v.trim().is_empty()
        && v.chars().count() <= max
        && !v.contains(['/', '\\'])
        && !v.chars().any(char::is_control)
        && !matches!(v, "." | "..")
}
fn valid_hash(v: &str) -> bool {
    v.len() == 64
        && v.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}
fn count(size: i64) -> i32 {
    ((size + PART - 1) / PART) as i32
}
fn length(size: i64, n: i32) -> Result<i64, Problem> {
    if n < 1 || n > count(size) {
        return Err(INVALID);
    }
    Ok((size - (n as i64 - 1) * PART).min(PART))
}
pub(super) fn key(id: Uuid, n: i32) -> String {
    format!("files/projects/{id}/{n}")
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Name {
    name: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewFile {
    name: String,
    size: i64,
    sha256: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    role: String,
}
#[derive(Deserialize)]
struct Page {
    offset: Option<u32>,
}
#[derive(sqlx::FromRow, Serialize)]
struct File {
    id: Uuid,
    project: Uuid,
    uploader: String,
    name: String,
    #[serde(rename = "size")]
    size_bytes: i64,
    sha256: String,
    state: String,
    #[serde(skip)]
    role: String,
}
impl File {
    fn can_write(&self, user: &str) -> bool {
        self.role == "owner" || (self.role == "editor" && self.uploader == user)
    }
    fn uploader(&self, user: &str) -> Result<(), Problem> {
        if self.uploader != user || !self.can_write(user) {
            return Err(DENIED);
        }
        Ok(())
    }
}

async fn projects(State(s): State<Shared>, h: HeaderMap, Query(page): Query<Page>) -> Reply {
    let rows:Vec<(Uuid,String,String)>=sqlx::query_as("SELECT p.id,p.name,m.role FROM hdm.projects p JOIN hdm.members m ON m.project=p.id WHERE principal=$1 ORDER BY p.created_at DESC,p.id LIMIT 100 OFFSET $2").bind(actor(&h)).bind(page.offset.unwrap_or(0) as i64).fetch_all(&s.db).await?;
    Ok(Json(
        json!({"items":rows.into_iter().map(|(id,name,role)|json!({"id":id,"name":name,"role":role})).collect::<Vec<_>>()}),
    ))
}
async fn create(State(s): State<Shared>, h: HeaderMap, Json(body): Json<Name>) -> Reply {
    if !valid_name(&body.name, 120) {
        return Err(INVALID);
    }
    let id = Uuid::new_v4();
    let user = actor(&h);
    let mut tx = s.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM hdm.projects WHERE creator=$1")
        .bind(user)
        .fetch_one(&mut *tx)
        .await?;
    if total >= 32 {
        return Err(QUOTA);
    }
    sqlx::query("INSERT INTO hdm.projects(id,name,creator) VALUES($1,$2,$3)")
        .bind(id)
        .bind(body.name)
        .bind(user)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO hdm.members VALUES($1,$2,'owner')")
        .bind(id)
        .bind(user)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({"id":id,"role":"owner"})))
}
async fn project(tx: &mut Tx<'_>, id: Uuid, user: &str) -> Result<String, Problem> {
    let role=sqlx::query_scalar("SELECT m.role FROM hdm.projects p JOIN hdm.members m ON m.project=p.id WHERE p.id=$1 AND m.principal=$2 FOR UPDATE OF p, m")
 .bind(id).bind(user).fetch_optional(&mut **tx).await?.ok_or(MISSING)?;
    Ok(role)
}
async fn drop_project(State(s): State<Shared>, h: HeaderMap, Path(id): Path<Uuid>) -> Reply {
    let mut tx = s.db.begin().await?;
    if project(&mut tx, id, actor(&h)).await? != "owner" {
        return Err(DENIED);
    }
    let done=sqlx::query("DELETE FROM hdm.projects WHERE id=$1 AND NOT EXISTS(SELECT 1 FROM hdm.project_files WHERE project=$1)").bind(id).execute(&mut *tx).await?;
    if done.rows_affected() == 0 {
        return Err(CONFLICT);
    }
    tx.commit().await?;
    Ok(Json(json!({"deleted":true})))
}
async fn members(State(s): State<Shared>, h: HeaderMap, Path(id): Path<Uuid>) -> Reply {
    let mut tx = s.db.begin().await?;
    if project(&mut tx, id, actor(&h)).await? != "owner" {
        return Err(DENIED);
    }
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT principal,role FROM hdm.members WHERE project=$1 ORDER BY principal",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(
        json!({"items":rows.into_iter().map(|(user,role)|json!({"user":user,"role":role})).collect::<Vec<_>>()}),
    ))
}
async fn grant(
    State(s): State<Shared>,
    h: HeaderMap,
    Path((id, user)): Path<(Uuid, String)>,
    Json(g): Json<Grant>,
) -> Reply {
    if !matches!(g.role.as_str(), "editor" | "viewer") {
        return Err(INVALID);
    }
    member(&s, id, actor(&h), user, Some(g.role)).await
}
async fn revoke(
    State(s): State<Shared>,
    h: HeaderMap,
    Path((id, user)): Path<(Uuid, String)>,
) -> Reply {
    member(&s, id, actor(&h), user, None).await
}
async fn member(s: &Data, id: Uuid, me: &str, user: String, role: Option<String>) -> Reply {
    if user.is_empty()
        || user.len() > 128
        || !user
            .bytes()
            .all(|x| x.is_ascii_alphanumeric() || b"_@.:-".contains(&x))
    {
        return Err(INVALID);
    }
    let principal = format!("jwt:{user}");
    let mut tx = s.db.begin().await?;
    if project(&mut tx, id, me).await? != "owner" || me == principal {
        return Err(DENIED);
    }
    if let Some(role) = role {
        let full: bool = sqlx::query_scalar(
            "SELECT count(*)>=256 FROM hdm.members WHERE project=$1 AND principal<>$2",
        )
        .bind(id)
        .bind(&principal)
        .fetch_one(&mut *tx)
        .await?;
        if full {
            return Err(QUOTA);
        }
        sqlx::query("INSERT INTO hdm.members VALUES($1,$2,$3) ON CONFLICT(project,principal) DO UPDATE SET role=excluded.role WHERE members.role<>'owner'").bind(id).bind(principal).bind(role).execute(&mut *tx).await?;
    } else {
        sqlx::query("DELETE FROM hdm.members WHERE project=$1 AND principal=$2 AND role<>'owner'")
            .bind(id)
            .bind(principal)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({"updated":true})))
}
async fn list(
    State(s): State<Shared>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Query(page): Query<Page>,
) -> Reply {
    let mut tx = s.db.begin().await?;
    project(&mut tx, id, actor(&h)).await?;
    let files:Vec<File>=sqlx::query_as(&format!("SELECT {COLUMNS} FROM hdm.project_files f JOIN hdm.members m ON f.project=m.project WHERE m.principal=$1 AND f.project=$2 AND f.bucket=$3 ORDER BY f.created_at DESC,f.id LIMIT 100 OFFSET $4"))
 .bind(actor(&h)).bind(id).bind(s.store.bucket.name()).bind(page.offset.unwrap_or(0) as i64).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"items":files})))
}
async fn initiate(
    State(s): State<Shared>,
    h: HeaderMap,
    Path(p): Path<Uuid>,
    Json(f): Json<NewFile>,
) -> Reply {
    if !valid_name(&f.name, 255) || !(1..=LIMIT).contains(&f.size) || !valid_hash(&f.sha256) {
        return Err(INVALID);
    }
    let id = Uuid::new_v4();
    let user = actor(&h);
    let mut tx = s.db.begin().await?;
    if project(&mut tx, p, user).await? == "viewer" {
        return Err(DENIED);
    }
    let (used,files):(i64,i64)=sqlx::query_as("SELECT coalesce(sum(size_bytes),0)::bigint,count(*) FROM hdm.project_files WHERE project=$1").bind(p).fetch_one(&mut *tx).await?;
    if used + f.size > PROJECT_LIMIT || files >= 10000 {
        return Err(QUOTA);
    }
    sqlx::query("INSERT INTO hdm.project_files(id,project,uploader,name,bucket,size_bytes,sha256) VALUES($1,$2,$3,$4,$5,$6,$7)")
 .bind(id).bind(p).bind(user).bind(f.name).bind(s.store.bucket.name()).bind(f.size).bind(f.sha256).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"id":id,"part_size":PART,"part_count":count(f.size),"state":"uploading"}),
    ))
}

// Lock the file only for state transitions. Uploads share a file lock and
// serialize writes to the same part; no open transaction spans client uploads.
async fn file(
    tx: &mut Tx<'_>,
    s: &Data,
    id: Uuid,
    user: &str,
    exclusive: bool,
) -> Result<File, Problem> {
    lookup(tx, s.store.bucket.name(), id, user, exclusive).await
}
async fn lookup(
    tx: &mut Tx<'_>,
    bucket: &str,
    id: Uuid,
    user: &str,
    exclusive: bool,
) -> Result<File, Problem> {
    let lock = if exclusive {
        "FOR UPDATE OF f"
    } else {
        "FOR SHARE OF f"
    };
    let f=sqlx::query_as(&format!("SELECT {COLUMNS} FROM hdm.project_files f JOIN hdm.members m ON m.project=f.project WHERE f.id=$1 AND m.principal=$2 AND f.bucket=$3 {lock}"))
 .bind(id).bind(user).bind(bucket).fetch_optional(&mut **tx).await?.ok_or(MISSING)?;
    Ok(f)
}
async fn status(State(s): State<Shared>, h: HeaderMap, Path(id): Path<Uuid>) -> Reply {
    let mut tx = s.db.begin().await?;
    let f = file(&mut tx, &s, id, actor(&h), false).await?;
    let parts: Vec<i32> = sqlx::query_scalar(
        "SELECT part_no FROM hdm.file_parts WHERE file_id=$1 AND confirmed ORDER BY part_no",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let mut meta = json!(f);
    lifecycle::describe(&mut tx, &f, &mut meta).await?;
    tx.commit().await?;
    meta["part_size"] = json!(PART);
    meta["part_count"] = json!(count(f.size_bytes));
    meta["uploaded"] = json!(parts);
    Ok(Json(meta))
}
async fn upload_part(
    State(s): State<Shared>,
    h: HeaderMap,
    Path((id, n)): Path<(Uuid, i32)>,
    data: Bytes,
) -> Reply {
    let user = actor(&h);
    let hash = digest(&data);
    if h.get("x-part-sha256").and_then(|v| v.to_str().ok()) != Some(hash.as_str()) {
        return Err(HASH);
    }
    // Reserve the immutable digest before touching S3, including on crash.
    let mut tx = s.db.begin().await?;
    let f = file(&mut tx, &s, id, user, false).await?;
    f.uploader(user)?;
    if f.state != "uploading" {
        return Err(CONFLICT);
    }
    if length(f.size_bytes, n)? != data.len() as i64 {
        return Err(INVALID);
    }
    sqlx::query("INSERT INTO hdm.file_parts(file_id,part_no,sha256) VALUES($1,$2,$3) ON CONFLICT DO NOTHING").bind(id).bind(n).bind(&hash).execute(&mut *tx).await?;
    tx.commit().await?;
    let mut tx = s.db.begin().await?;
    let f = file(&mut tx, &s, id, user, false).await?;
    f.uploader(user)?;
    if f.state != "uploading" {
        return Err(CONFLICT);
    }
    let (original, confirmed): (String, bool) = sqlx::query_as(
        "SELECT sha256,confirmed FROM hdm.file_parts WHERE file_id=$1 AND part_no=$2 FOR UPDATE",
    )
    .bind(id)
    .bind(n)
    .fetch_one(&mut *tx)
    .await?;
    if original != hash {
        return Err(CONFLICT);
    }
    if !confirmed {
        s.store.put(&key(id, n), data).await?;
        sqlx::query("UPDATE hdm.file_parts SET confirmed=true,changed_at=clock_timestamp() WHERE file_id=$1 AND part_no=$2")
            .bind(id)
            .bind(n)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({"part":n,"sha256":hash,"replayed":confirmed})))
}
async fn complete(State(s): State<Shared>, h: HeaderMap, Path(id): Path<Uuid>) -> Reply {
    let mut tx = s.db.begin().await?;
    let f = file(&mut tx, &s, id, actor(&h), true).await?;
    f.uploader(actor(&h))?;
    if matches!(f.state.as_str(), "ready" | "verifying") {
        return Ok(Json(json!({"state":f.state})));
    }
    if f.state != "uploading" {
        return Err(CONFLICT);
    }
    let total: i64 =
        sqlx::query_scalar("SELECT count(*) FROM hdm.file_parts WHERE file_id=$1 AND confirmed")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if total != count(f.size_bytes) as i64 {
        return Err(CONFLICT);
    }
    sqlx::query("UPDATE hdm.project_files SET state='verifying',retry_at=now() WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(json!({"state":"verifying"})))
}
async fn read_part(s: &Data, user: &str, id: Uuid, n: i32) -> Result<Bytes, Problem> {
    let mut tx = s.db.begin().await?;
    let f = file(&mut tx, s, id, user, false).await?;
    if f.state != "ready" {
        return Err(CONFLICT);
    }
    let len = length(f.size_bytes, n)?;
    let hash: String = sqlx::query_scalar(
        "SELECT sha256 FROM hdm.file_parts WHERE file_id=$1 AND part_no=$2 AND confirmed",
    )
    .bind(id)
    .bind(n)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(s.store.get(&key(id, n), len, &hash).await?)
}
async fn part(
    State(s): State<Shared>,
    h: HeaderMap,
    Path((id, n)): Path<(Uuid, i32)>,
) -> Result<Bytes, Problem> {
    read_part(&s, actor(&h), id, n).await
}
async fn content(
    State(s): State<Shared>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, Problem> {
    let permit = s
        .streams
        .clone()
        .try_acquire_owned()
        .map_err(|_| Problem(StatusCode::TOO_MANY_REQUESTS, "stream limit"))?;
    let user = actor(&h).to_owned();
    let mut tx = s.db.begin().await?;
    let f = file(&mut tx, &s, id, &user, false).await?;
    if f.state != "ready" {
        return Err(CONFLICT);
    }
    tx.commit().await?;
    let stream = futures_util::stream::try_unfold(
        (s, user, 1, permit),
        move |(s, user, n, permit)| async move {
            if n > count(f.size_bytes) {
                return Ok::<_, std::io::Error>(None);
            }
            let b = read_part(&s, &user, id, n)
                .await
                .map_err(|_| std::io::Error::other("file unavailable"))?;
            Ok(Some((b, (s, user, n + 1, permit))))
        },
    );
    Ok(Response::builder()
        .header("content-type", "application/octet-stream")
        .header("content-length", f.size_bytes)
        .header("cache-control", "no-store")
        .body(Body::from_stream(stream))
        .unwrap())
}

// Claim a job with a short lease. Recheck the state between chunks so reads,
// cancellation and member changes never wait behind a whole-file hash.
async fn work(s: &Data) -> Result<bool, Problem> {
    let job:Option<(Uuid,String,i64,String)>=sqlx::query_as("UPDATE hdm.project_files SET retry_at=now()+interval '2 minutes' WHERE id=(SELECT id FROM hdm.project_files WHERE state IN ('verifying','deleting') AND retry_at<=now() AND bucket=$1 ORDER BY retry_at LIMIT 1 FOR UPDATE SKIP LOCKED) RETURNING id,state,size_bytes,sha256")
 .bind(s.store.bucket.name()).fetch_optional(&s.db).await?;
    let Some((id, state, size, expected)) = job else {
        return Ok(false);
    };
    let parts: Vec<(i32, String)> = sqlx::query_as(
        "SELECT part_no,sha256 FROM hdm.file_parts WHERE file_id=$1 ORDER BY part_no",
    )
    .bind(id)
    .fetch_all(&s.db)
    .await?;
    let mut hash = Sha256::new();
    for (n, checksum) in parts {
        let active=sqlx::query("UPDATE hdm.project_files SET retry_at=now()+interval '2 minutes' WHERE id=$1 AND state=$2").bind(id).bind(&state).execute(&s.db).await?;
        if active.rows_affected() == 0 {
            return Ok(true);
        }
        if state == "deleting" {
            s.store.delete(&key(id, n)).await?;
            sqlx::query("DELETE FROM hdm.file_parts WHERE file_id=$1 AND part_no=$2")
                .bind(id)
                .bind(n)
                .execute(&s.db)
                .await?;
        } else {
            match s.store.get(&key(id, n), length(size, n)?, &checksum).await {
                Ok(bytes) => hash.update(bytes),
                Err(Failure::Integrity) => {
                    failed(s, id).await?;
                    return Ok(true);
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    if state == "deleting" {
        sqlx::query("DELETE FROM hdm.project_files WHERE id=$1 AND state='deleting'")
            .bind(id)
            .execute(&s.db)
            .await?;
    } else if format!("{:x}", hash.finalize()) == expected {
        sqlx::query("UPDATE hdm.project_files SET state='ready' WHERE id=$1 AND state='verifying'")
            .bind(id)
            .execute(&s.db)
            .await?;
    } else {
        failed(s, id).await?
    }
    Ok(true)
}
async fn failed(s: &Data, id: Uuid) -> Result<(), Problem> {
    sqlx::query("UPDATE hdm.project_files SET state='failed',activity_at=now() WHERE id=$1 AND state='verifying'")
        .bind(id)
        .execute(&s.db)
        .await?;
    Ok(())
}
pub fn router(s: Shared) -> Router<Shared> {
    lifecycle::start(s.clone());
    tokio::spawn(async move {
        loop {
            match work(&s).await {
                Ok(true) => continue,
                Ok(false) => {}
                Err(e) => eprintln!("background file job: {e:?}"),
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    Router::new()
        .route("/projects", get(projects).post(create))
        .route("/projects/{id}", delete(drop_project))
        .route("/projects/{id}/members", get(members))
        .route("/projects/{id}/members/{user}", put(grant).delete(revoke))
        .route("/projects/{id}/files", get(list).post(initiate))
        .route("/files/{id}", get(status).delete(lifecycle::remove))
        .route("/files/{id}/restore", post(lifecycle::restore))
        .route("/files/{id}/retire", post(lifecycle::retire))
        .route("/files/{id}/purge", post(lifecycle::purge))
        .route("/files/{id}/complete", post(complete))
        .route("/files/{id}/parts/{n}", get(part).put(upload_part))
        .route("/files/{id}/content", get(content))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounds() {
        assert_eq!(count(PART), 1);
        assert_eq!(count(LIMIT), 8192);
        assert_eq!(length(PART + 3, 2).unwrap(), 3);
        assert!(length(PART, 0).is_err());
        assert!(length(PART, 2).is_err());
    }
    #[test]
    fn names() {
        assert!(!valid_name("../a", 255));
        assert!(!valid_name("a\\b", 255));
        assert!(valid_name("点云.las", 255));
        assert!(!valid_hash(&"x".repeat(64)));
    }
}
