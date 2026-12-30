//! Separate unified API listener for stateless file requests. No task registry.
use super::*;
use axum::{body::Body, routing::any};

#[derive(Clone)]
struct Center {
    client: reqwest::Client,
    base: String,
    token: String,
    slots: Arc<Semaphore>,
}

fn identity(h: &HeaderMap) -> Result<User, Error> {
    let user = User::read(h)?;
    if user.auth != "jwt" || !user.key.starts_with("jwt:") {
        return Err(Error(401, 1004, "JWT identity required"));
    }
    Ok(user)
}
async fn document(h: HeaderMap) -> Result<Response, Error> {
    identity(&h)?;
    Ok((
        [
            ("content-type", "application/json"),
            ("cache-control", "no-store"),
        ],
        include_str!("center.json"),
    )
        .into_response())
}

async fn forward(State(s): State<Center>, req: Request) -> Result<Response, Error> {
    let user = identity(req.headers())?;
    let permit = s.slots.try_acquire_owned().map_err(|_| busy())?;
    let (parts, body) = req.into_parts();
    let path = parts.uri.path_and_query().ok_or(unknown())?.as_str();
    if path.contains('%') || path.contains("..") || path.contains('\\') {
        return Err(Error(400, 1001, "invalid file path"));
    }
    let mut send = s
        .client
        .request(parts.method, format!("{}{}", s.base, path))
        .bearer_auth(s.token)
        .header("x-hdm-owner", user.key);
    for k in ["content-type", "x-part-sha256"] {
        if let Some(value) = parts.headers.get(k) {
            send = send.header(k, value)
        }
    }
    let max = if parts.uri.path().contains("/parts/") {
        8 << 20
    } else {
        16384
    };
    let data = axum::body::to_bytes(body, max)
        .await
        .map_err(|_| Error(413, 1001, "file request too large"))?;
    let r = send
        .body(data)
        .send()
        .await
        .map_err(|_| Error(502, 4002, "file center unavailable"))?;
    let status = r.status();
    if status.is_success()
        && r.headers()
            .get("content-type")
            .is_some_and(|v| v == "application/octet-stream")
    {
        let mut builder = Response::builder()
            .status(status)
            .header("content-type", "application/octet-stream")
            .header("cache-control", "no-store")
            .header("x-content-type-options", "nosniff")
            .header("content-disposition", "attachment");
        if let Some(len) = r.content_length() {
            builder = builder.header("content-length", len)
        }
        let stream = futures_util::stream::try_unfold((r, permit), |(mut r, slot)| async move {
            Ok::<_, reqwest::Error>(r.chunk().await?.map(|chunk| (chunk, (r, slot))))
        });
        return Ok(builder.body(Body::from_stream(stream)).unwrap());
    }
    let data = r
        .json::<Value>()
        .await
        .unwrap_or_else(|_| json!({"code":status.as_u16(),"message":status.canonical_reason()}));
    Ok((status, Json(data)).into_response())
}

pub async fn serve() {
    let state = Center {
        client: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(4))
            .read_timeout(Duration::from_secs(85))
            .build()
            .unwrap(),
        base: std::env::var("HDM_CENTER_URL").unwrap(),
        token: std::fs::read_to_string("/run/secrets/hdm-token")
            .unwrap()
            .trim()
            .to_owned(),
        slots: Arc::new(Semaphore::new(8)),
    };
    let spec: Value = serde_json::from_str(include_str!("center.json")).unwrap();
    let mut app = Router::new();
    for path in spec["paths"].as_object().unwrap().keys() {
        app = app.route(path.strip_prefix("/api/v1").unwrap(), any(forward));
    }
    let app = app
        .layer(middleware::from_fn(envelope))
        .route("/projects/openapi.json", get(document))
        .route("/health", get(|| async { StatusCode::OK }))
        .with_state(state);
    axum::serve(
        tokio::net::TcpListener::bind("0.0.0.0:8080").await.unwrap(),
        app,
    )
    .await
    .unwrap();
}
