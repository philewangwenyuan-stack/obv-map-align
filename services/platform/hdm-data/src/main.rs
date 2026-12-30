mod center;
#[cfg(test)]
mod lab;
mod storage;
mod tasks;
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{
    postgres::{PgConnectOptions, PgPoolOptions, PgSslMode},
    PgPool,
};
use std::{sync::Arc, time::Duration};
use subtle::ConstantTimeEq;
use uuid::Uuid;

const MAX: usize = 8 << 20;
struct Data {
    db: PgPool,
    store: storage::Storage,
    token: String,
    slots: tokio::sync::Semaphore,
    streams: Arc<tokio::sync::Semaphore>,
}
type Shared = Arc<Data>;

#[derive(Debug)]
enum Failure {
    Database,
    Storage,
    Integrity,
    Missing,
}
impl From<sqlx::Error> for Failure {
    fn from(_: sqlx::Error) -> Self {
        Self::Database
    }
}
impl From<reqwest::Error> for Failure {
    fn from(_: reqwest::Error) -> Self {
        Self::Storage
    }
}
impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        match self {
            Self::Missing => StatusCode::NOT_FOUND,
            e => {
                eprintln!("file operation failed: {e:?}");
                StatusCode::BAD_GATEWAY
            }
        }
        .into_response()
    }
}

fn setting(k: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| panic!("missing {k}"))
}
fn secret(k: &str) -> String {
    let value = std::fs::read_to_string(format!("/run/secrets/{k}")).expect("missing secret");
    let v = value.trim();
    assert!(!v.is_empty());
    v.to_owned()
}
fn digest(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn owner(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("x-hdm-owner")?
        .to_str()
        .ok()
        .filter(|v| !v.is_empty() && v.len() <= 160 && v.trim() == *v)
}
async fn guard(State(s): State<Shared>, req: Request, next: Next) -> Response {
    let token = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !bool::from(token.as_bytes().ct_eq(s.token.as_bytes())) || owner(req.headers()).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Ok(_slot) = s.slots.try_acquire() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    match tokio::time::timeout(Duration::from_secs(100), next.run(req)).await {
        Ok(r) => r,
        Err(_) => StatusCode::GATEWAY_TIMEOUT.into_response(),
    }
}

async fn upload(State(s): State<Shared>, h: HeaderMap, data: Bytes) -> Result<Response, Failure> {
    if data.is_empty() {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    }
    let id = Uuid::new_v4();
    let key = format!("files/{id}");
    let hash = digest(&data);
    let size = data.len() as i64;
    sqlx::query("INSERT INTO hdm.files (id,owner_id,bucket,object_key,size_bytes,sha256) VALUES ($1,$2,$3,$4,$5,$6)")
 .bind(id).bind(owner(&h).unwrap()).bind(s.store.bucket.name()).bind(&key).bind(size).bind(&hash).execute(&s.db).await?;
    // On an ambiguous failure keep the row for reconciliation. Never publish unverified bytes.
    s.store.put(&key, data).await?;
    s.store.get(&key, size, &hash).await?;
    let done = sqlx::query("UPDATE hdm.files SET state='ready' WHERE id=$1 AND state='pending'")
        .bind(id)
        .execute(&s.db)
        .await?;
    if done.rows_affected() != 1 {
        return Err(Failure::Database);
    }
    Ok((
        StatusCode::CREATED,
        Json(json!({"id":id,"size":size,"sha256":hash})),
    )
        .into_response())
}
async fn download(
    State(s): State<Shared>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, Failure> {
    let (key,size,hash):(String,i64,String)=sqlx::query_as("SELECT object_key,size_bytes,sha256 FROM hdm.files WHERE id=$1 AND owner_id=$2 AND bucket=$3 AND state='ready'")
 .bind(id).bind(owner(&h).unwrap()).bind(s.store.bucket.name()).fetch_optional(&s.db).await?.ok_or(Failure::Missing)?;
    Ok((
        [
            ("cache-control", "no-store"),
            ("content-type", "application/octet-stream"),
        ],
        s.store.get(&key, size, &hash).await?,
    )
        .into_response())
}
async fn remove(
    State(s): State<Shared>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, Failure> {
    let key:String=sqlx::query_scalar("UPDATE hdm.files SET state='deleting' WHERE id=$1 AND owner_id=$2 AND bucket=$3 AND state IN ('ready','deleting') RETURNING object_key")
 .bind(id).bind(owner(&h).unwrap()).bind(s.store.bucket.name()).fetch_optional(&s.db).await?.ok_or(Failure::Missing)?;
    s.store.delete(&key).await?;
    sqlx::query("DELETE FROM hdm.files WHERE id=$1 AND state='deleting'")
        .bind(id)
        .execute(&s.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn ready(State(s): State<Shared>) -> Result<StatusCode, Failure> {
    sqlx::query("SELECT 1 FROM hdm.files LIMIT 0")
        .execute(&s.db)
        .await?;
    Ok(StatusCode::OK)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mode = std::env::args().nth(1).expect("serve or migrate");
    let ca = setting("HDM_CA_FILE");
    let opts = PgConnectOptions::new()
        .host(&setting("HDM_PG_HOST"))
        .port(setting("HDM_PG_PORT").parse()?)
        .database(&setting("HDM_DATABASE"))
        .username(&setting("HDM_PG_USER"))
        .password(&secret("pg"))
        .ssl_mode(PgSslMode::VerifyFull)
        .ssl_root_cert(&ca)
        .options([
            ("search_path", "hdm"),
            ("lock_timeout", "5s"),
            ("statement_timeout", "30s"),
        ]);
    let db = PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(8))
        .connect_with(opts)
        .await?;
    let (tls,postgis):(String,String)=sqlx::query_as("SELECT version, public.postgis_lib_version() FROM pg_catalog.pg_stat_ssl WHERE pid=pg_backend_pid() AND ssl").fetch_one(&db).await?;
    println!("PostgreSQL {tls}, PostGIS {postgis}");
    if mode == "migrate" {
        sqlx::migrate!().run(&db).await?;
        println!("schema current");
        return Ok(());
    }
    if mode == "task-count" {
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM hdm.tasks WHERE status IN ('QUEUED','RUNNING')",
        )
        .fetch_one(&db)
        .await?;
        println!("active={n}");
        return Ok(());
    }
    if mode == "reconcile" {
        storage::Storage::new(&std::fs::read(ca)?)?
            .reconcile(&db)
            .await
            .map_err(|_| "reconciliation incomplete or discrepancies found")?;
        return Ok(());
    }
    if mode == "tasks" {
        return tasks::serve(db).await;
    }
    assert!(matches!(mode.as_str(), "serve" | "center"));
    let state = Arc::new(Data {
        db,
        store: storage::Storage::new(&std::fs::read(ca)?)?,
        token: secret("token"),
        slots: tokio::sync::Semaphore::new(4),
        streams: Arc::new(tokio::sync::Semaphore::new(4)),
    });
    let routes = if mode == "center" {
        sqlx::query("SELECT id FROM hdm.project_files LIMIT 0")
            .execute(&state.db)
            .await?;
        center::router(state.clone())
    } else {
        Router::new()
            .route("/v1/files", post(upload))
            .route("/v1/files/{id}", get(download).delete(remove))
    };
    let app = routes
        .layer(DefaultBodyLimit::max(MAX))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .route("/health", get(ready))
        .with_state(state);
    axum::serve(tokio::net::TcpListener::bind("0.0.0.0:8080").await?, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hashes() {
        assert_eq!(
            digest(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        )
    }
    #[test]
    fn owners() {
        let mut h = HeaderMap::new();
        assert_eq!(owner(&h), None);
        h.insert("x-hdm-owner", "a".repeat(161).parse().unwrap());
        assert_eq!(owner(&h), None);
        h.insert("x-hdm-owner", "alice".parse().unwrap());
        assert_eq!(owner(&h), Some("alice"))
    }
}
