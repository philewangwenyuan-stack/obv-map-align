mod openapi;
use algo_runtime as rt;
mod metrics;
mod solver;
use axum::{
    extract::{DefaultBodyLimit, FromRequest, Multipart, Request, State},
    http::{
        header::{CONTENT_LENGTH, CONTENT_TYPE, TRANSFER_ENCODING},
        Method, StatusCode,
    },
    response::{IntoResponse, Response},
    Json, Router,
};
use clap::Parser;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddrV4},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpListener, sync::Semaphore, time::timeout};

const MAX_REQUEST_BYTES: usize = 32 * 1024 * 1024;

#[derive(Default)]
struct Upload {
    payload: Value,
    files: HashMap<String, Vec<u8>>,
}

#[derive(Parser)]
#[command(about = "HTTP adapter for the C++ HDM map alignment solver")]
struct Options {
    #[arg(long)]
    binary: PathBuf,
    #[arg(long, default_value = "127.0.0.1")]
    bind: Ipv4Addr,
    #[arg(long, default_value_t = 8765)]
    port: u16,
}

struct App {
    pool: solver::Pool,
    job_slot: Semaphore,
}

struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    fn internal(error: impl std::fmt::Display) -> Self {
        eprintln!("HTTP adapter error: {error}");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "HTTP adapter failed")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

async fn multipart(request: Request) -> Result<Upload, ApiError> {
    let mut form = Multipart::from_request(request, &())
        .await
        .map_err(|_| ApiError::bad("Invalid multipart boundary"))?;
    let mut upload = Upload::default();
    let mut names = HashMap::new();
    let mut texts = HashMap::new();
    while let Some(field) = form
        .next_field()
        .await
        .map_err(|_| ApiError::bad("Malformed multipart body"))?
    {
        let name = field.name().unwrap_or_default().to_owned();
        match name.as_str() {
            "reference_pgm" | "moving_pgm" => {
                let key = name.trim_end_matches("_pgm").to_owned();
                let filename = field
                    .file_name()
                    .ok_or_else(|| ApiError::bad("PGM filename required"))?
                    .to_owned();
                if names.insert(key.clone(), filename).is_some() {
                    return Err(ApiError::bad("Duplicate PGM"));
                }
                let bytes = field
                    .bytes()
                    .await
                    .map_err(|_| ApiError::bad("Invalid PGM part"))?;
                upload.files.insert(key, bytes.to_vec());
            }
            "reference_yaml" | "moving_yaml" | "options" | "config_yaml" => {
                let bytes = field
                    .bytes()
                    .await
                    .map_err(|_| ApiError::bad("Invalid text part"))?;
                if bytes.len() > 256 * 1024 {
                    return Err(ApiError::new(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "Text part exceeds 256 KiB",
                    ));
                }
                let text = String::from_utf8(bytes.to_vec())
                    .map_err(|_| ApiError::bad("Expected UTF-8"))?;
                if texts.insert(name, text).is_some() {
                    return Err(ApiError::bad("Duplicate text part"));
                }
            }
            _ => return Err(ApiError::bad("Unknown multipart field")),
        }
    }
    let options = texts
        .remove("options")
        .ok_or_else(|| ApiError::bad("Missing options"))?;
    let mut input: serde_json::Map<String, Value> = serde_json::from_str(&options)
        .map_err(|_| ApiError::bad("Expected JSON options object"))?;
    if input.keys().any(|k| {
        !matches!(
            k.as_str(),
            "reference_grid_pose_in_obv"
                | "moving_grid_pose_in_obv"
                | "reference_slam_origin_in_obv"
                | "moving_slam_origin_in_obv"
        )
    }) {
        return Err(ApiError::bad("Unknown pose option"));
    }
    for key in ["reference", "moving"] {
        let filename = names
            .remove(key)
            .ok_or_else(|| ApiError::bad(format!("Missing {key}_pgm")))?;
        let yaml = texts
            .remove(&format!("{key}_yaml"))
            .ok_or_else(|| ApiError::bad(format!("Missing {key}_yaml")))?;
        input.insert(key.into(), json!({"pgm_name":filename, "yaml_text":yaml}));
    }
    if let Some(config) = texts.remove("config_yaml") {
        input.insert("config_yaml".into(), config.into());
    }
    upload.payload = Value::Object(input);
    Ok(upload)
}

async fn read_payload(request: Request, binary: bool) -> Result<Upload, ApiError> {
    let headers = request.headers();
    let json_type = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"));
    if !binary && !json_type {
        return Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Expected application/json",
        ));
    }

    let mut lengths = headers.get_all(CONTENT_LENGTH).iter();
    let first = lengths.next();
    if first.is_none() || lengths.next().is_some() || headers.contains_key(TRANSFER_ENCODING) {
        return Err(ApiError::bad(
            "Expected exactly one Content-Length and no Transfer-Encoding",
        ));
    }
    let size = first
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty() && v.len() <= 12 && v.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&size| size > 0)
        .ok_or_else(|| ApiError::bad("Invalid Content-Length"))?;
    if size > MAX_REQUEST_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request exceeds 32 MiB",
        ));
    }

    if binary {
        if !headers
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .eq_ignore_ascii_case("multipart/form-data")
            })
        {
            return Err(ApiError::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Expected multipart/form-data",
            ));
        }
        return timeout(Duration::from_secs(30), multipart(request))
            .await
            .map_err(|_| ApiError::new(StatusCode::REQUEST_TIMEOUT, "Upload timed out"))?;
    }
    let mut data = Vec::with_capacity(size);
    let mut body = request.into_body();
    while let Some(frame) = timeout(Duration::from_secs(30), body.frame())
        .await
        .map_err(|_| ApiError::new(StatusCode::REQUEST_TIMEOUT, "Request body timed out"))?
    {
        if let Ok(bytes) = frame
            .map_err(|_| ApiError::bad("Incomplete request body"))?
            .into_data()
        {
            if bytes.len() > size - data.len() {
                return Err(ApiError::bad("Request body exceeds Content-Length"));
            }
            data.extend_from_slice(&bytes);
        }
    }
    if data.len() != size {
        return Err(ApiError::bad("Incomplete request body"));
    }
    let payload = serde_json::from_slice(&data).map_err(|_| ApiError::bad("Invalid JSON body"))?;
    Ok(Upload {
        payload,
        ..Upload::default()
    })
}

async fn dispatch(State(app): State<Arc<App>>, request: Request) -> Result<Response, ApiError> {
    let path = request
        .uri()
        .path_and_query()
        .map_or("/", |path| path.as_str());
    let operation = match (request.method(), path) {
        (&Method::GET, "/metrics") => {
            return Ok((metrics::render() + &rt::metrics()).into_response())
        }
        (&Method::GET, "/health") => return Ok(Json(json!({ "status": "ok" })).into_response()),
        (&Method::POST, "/v1/place") => solver::Operation::Place,
        (&Method::POST, "/v1/align" | "/v2/align") => solver::Operation::Align,
        (&Method::GET | &Method::POST, _) => {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "Unknown endpoint"));
        }
        _ => {
            return Err(ApiError::new(
                StatusCode::NOT_IMPLEMENTED,
                "Unsupported HTTP method",
            ));
        }
    };
    let binary = path == "/v2/align";
    let h = request.headers().clone();
    let upload = read_payload(request, binary).await?;
    Ok(rt::submit(h, move |p| async move {
        compute(app, operation, upload, p)
            .await
            .unwrap_or_else(IntoResponse::into_response)
    })
    .await)
}
async fn compute(
    app: Arc<App>,
    operation: solver::Operation,
    upload: Upload,
    p: rt::Progress,
) -> Result<Response, ApiError> {
    let waiting = metrics::waiting();
    let _slot = app.job_slot.acquire().await.map_err(ApiError::internal)?;
    drop(waiting);
    p.set("preparing", 15);
    let (result, cache) = app.pool.run(operation, upload, &p).await?;
    let outcome = match result.get("status").and_then(Value::as_str) {
        Some("accepted") => "accepted",
        Some("needs_review") => "needs_review",
        Some("no_match") => "no_match",
        _ => "placed",
    };
    metrics::record(outcome, cache);
    Ok((
        [("x-obv-reference-cache", cache), ("x-obv-result", outcome)],
        Json(result),
    )
        .into_response())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = Options::parse();
    let binary = options.binary.canonicalize()?;
    if !binary.is_file() {
        return Err(format!("C++ executable not found: {}", binary.display()).into());
    }
    let workers = rt::init("map-align").max;
    let cache: bool = std::env::var("OBV_REFERENCE_CACHE")
        .unwrap_or_else(|_| "true".into())
        .parse()?;
    let app = Arc::new(App {
        pool: solver::Pool::new(binary, cache),
        job_slot: Semaphore::new(workers),
    });
    rt::cleanup();
    let bg = app.clone();
    tokio::spawn(async move {
        loop {
            bg.pool.maintain();
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    let listener = TcpListener::bind(SocketAddrV4::new(options.bind, options.port)).await?;
    println!("Listening on http://{}", listener.local_addr()?);
    axum::serve(
        listener,
        Router::new()
            .route(
                "/internal/jobs/{id}/cancel",
                axum::routing::post(rt::cancel_job),
            )
            .route("/openapi.json", axum::routing::get(openapi::spec))
            .route(
                "/v1/jobs/{id}",
                axum::routing::get(|r: Request| async move {
                    rt::lookup(
                        r.headers(),
                        r.uri().path().split('/').nth(3).unwrap_or(""),
                        false,
                    )
                }),
            )
            .route(
                "/v1/jobs/{id}/result",
                axum::routing::get(|r: Request| async move {
                    rt::lookup(
                        r.headers(),
                        r.uri().path().split('/').nth(3).unwrap_or(""),
                        true,
                    )
                }),
            )
            .fallback(dispatch)
            .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
            .with_state(app),
    )
    .await?;
    Ok(())
}
