mod solver;

use axum::{
    extract::{Request, State},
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
    net::{Ipv4Addr, SocketAddrV4},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpListener, sync::Semaphore, time::timeout};

const MAX_REQUEST_BYTES: usize = 32 * 1024 * 1024;

#[derive(Parser)]
#[command(about = "HTTP adapter for the C++ OBV map alignment solver")]
struct Options {
    #[arg(long)]
    binary: PathBuf,
    #[arg(long, default_value = "127.0.0.1")]
    bind: Ipv4Addr,
    #[arg(long, default_value_t = 8765)]
    port: u16,
}

struct App {
    binary: PathBuf,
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

async fn read_payload(request: Request) -> Result<Value, ApiError> {
    let headers = request.headers();
    let json_type = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"));
    if !json_type {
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
    serde_json::from_slice(&data).map_err(|_| ApiError::bad("Invalid JSON body"))
}

async fn dispatch(State(app): State<Arc<App>>, request: Request) -> Result<Json<Value>, ApiError> {
    let path = request
        .uri()
        .path_and_query()
        .map_or("/", |path| path.as_str());
    let operation = match (request.method(), path) {
        (&Method::GET, "/health") => return Ok(Json(json!({ "status": "ok" }))),
        (&Method::POST, "/v1/place") => solver::Operation::Place,
        (&Method::POST, "/v1/align") => solver::Operation::Align,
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
    // Preserve the previous single-job limit, while allowing health probes to
    // respond even when the solver is busy.
    let _slot = app.job_slot.acquire().await.map_err(ApiError::internal)?;
    let payload = read_payload(request).await?;
    solver::run(&app.binary, operation, payload).await.map(Json)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = Options::parse();
    let binary = options.binary.canonicalize()?;
    if !binary.is_file() {
        return Err(format!("C++ executable not found: {}", binary.display()).into());
    }
    let app = Arc::new(App {
        binary,
        job_slot: Semaphore::new(1),
    });
    let listener = TcpListener::bind(SocketAddrV4::new(options.bind, options.port)).await?;
    println!("Listening on http://{}", listener.local_addr()?);
    axum::serve(listener, Router::new().fallback(dispatch).with_state(app)).await?;
    Ok(())
}
