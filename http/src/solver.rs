use crate::ApiError;
use axum::http::StatusCode;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{Map, Value};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tempfile::TempDir;
use tokio::{process::Command, task::spawn_blocking, time::timeout};

const MAX_YAML_BYTES: usize = 256 * 1024;
const MAX_MAP_PIXELS: u64 = 24_000_000;

#[derive(Clone, Copy)]
pub enum Operation {
    Place,
    Align,
}

type Object = Map<String, Value>;

fn object<'a>(value: Option<&'a Value>, name: &str) -> Result<&'a Object, ApiError> {
    value
        .and_then(Value::as_object)
        .ok_or_else(|| ApiError::bad(format!("{name} must be an object")))
}

fn yaml<'a>(value: Option<&'a Value>, name: &str) -> Result<&'a str, ApiError> {
    let text = value
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ApiError::bad(format!("{name} must be nonempty YAML text")))?;
    if text.len() > MAX_YAML_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("{name} exceeds the YAML limit"),
        ));
    }
    Ok(text)
}

fn pgm_token<'a>(remaining: &mut &'a [u8]) -> &'a [u8] {
    loop {
        let whitespace = remaining
            .iter()
            .take_while(|b| b.is_ascii_whitespace())
            .count();
        *remaining = &remaining[whitespace..];
        if remaining.first() != Some(&b'#') {
            break;
        }
        let comment = remaining
            .iter()
            .position(|&b| b == b'\r' || b == b'\n')
            .unwrap_or(remaining.len());
        *remaining = &remaining[comment..];
    }
    let end = remaining
        .iter()
        .position(|b| b.is_ascii_whitespace() || *b == b'#')
        .unwrap_or(remaining.len());
    let (token, rest) = remaining.split_at(end);
    *remaining = rest;
    token
}

fn pgm_bytes(value: Option<&Value>) -> Result<Vec<u8>, ApiError> {
    let encoded = value
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad("pgm_base64 must be a base64 string"))?;
    let data = STANDARD
        .decode(encoded)
        .map_err(|_| ApiError::bad("Invalid pgm_base64"))?;
    let mut header = data.as_slice();
    let magic = pgm_token(&mut header);
    let mut number = || {
        let token = pgm_token(&mut header);
        if token.is_empty() || token.len() > 9 || !token.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(token).ok()?.parse::<u64>().ok()
    };
    let (width, height) = match (magic, number(), number(), number()) {
        (b"P2" | b"P5", Some(w @ 1..), Some(h @ 1..), Some(1..=255)) => (w, h),
        _ => return Err(ApiError::bad("Expected an 8-bit P2 or P5 PGM")),
    };
    if width.max(height) > 8192 || width * height > MAX_MAP_PIXELS {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "PGM dimensions exceed the map limit",
        ));
    }
    Ok(data)
}

fn map_files(value: Option<&Value>, dir: &Path) -> Result<(PathBuf, PathBuf), ApiError> {
    let map = object(value, "map")?;
    let name = map
        .get("pgm_name")
        .and_then(Value::as_str)
        .filter(|name| {
            (5..=160).contains(&name.chars().count())
                && Path::new(name)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("pgm"))
                && !name
                    .chars()
                    .any(|c| c <= '\u{1f}' || r#"<>:"/\|?*"#.contains(c))
        })
        .ok_or_else(|| ApiError::bad("pgm_name must be a PGM basename without path separators"))?;
    let pgm = pgm_bytes(map.get("pgm_base64"))?;
    let metadata = yaml(map.get("yaml_text"), "yaml_text")?;
    fs::create_dir(dir).map_err(ApiError::internal)?;
    let pgm_path = dir.join(name);
    let yaml_path = dir.join("map.yaml");
    fs::write(&pgm_path, pgm).map_err(ApiError::internal)?;
    fs::write(&yaml_path, metadata).map_err(ApiError::internal)?;
    Ok((pgm_path, yaml_path))
}

fn pose_arg(
    args: &mut Vec<OsString>,
    value: &Value,
    key: &str,
    flag: &str,
) -> Result<(), ApiError> {
    let pose = object(Some(value), key)?;
    args.push(flag.into());
    for field in ["x_m", "y_m", "yaw_rad"] {
        let number = pose
            .get(field)
            .and_then(Value::as_f64)
            .filter(|v| v.abs() <= 1e9)
            .ok_or_else(|| {
                ApiError::bad(format!(
                    "{key} requires finite numeric x_m, y_m and yaw_rad in range"
                ))
            })?;
        args.push(number.to_string().into());
    }
    Ok(())
}

fn grid_arg(
    args: &mut Vec<OsString>,
    input: &Object,
    prefix: &str,
    required: bool,
) -> Result<(), ApiError> {
    let grid = format!("{prefix}_grid_pose_in_obv");
    let slam = format!("{prefix}_slam_origin_in_obv");
    match (input.get(&grid), input.get(&slam)) {
        (Some(_), Some(_)) => Err(ApiError::bad(format!(
            "Specify only one of {grid} or {slam}"
        ))),
        (Some(value), None) => pose_arg(args, value, &grid, &format!("--{prefix}-grid-obv")),
        (None, Some(value)) => pose_arg(args, value, &slam, &format!("--{prefix}-slam-obv")),
        (None, None) if required => Err(ApiError::bad(format!("Specify {grid} or {slam}"))),
        (None, None) => Ok(()),
    }
}

struct Job {
    _work: TempDir,
    args: Vec<OsString>,
    result: PathBuf,
    overlay: Option<PathBuf>,
}

fn prepare(operation: Operation, payload: Value) -> Result<Job, ApiError> {
    let input = object(Some(&payload), "request")?;
    let work = tempfile::Builder::new()
        .prefix("obv-map-align-")
        .tempdir()
        .map_err(ApiError::internal)?;
    let dir = work.path();
    let result = dir.join("result.json");
    let mut args = vec![
        match operation {
            Operation::Place => "place",
            Operation::Align => "align",
        }
        .into(),
        "--json".into(),
        result.clone().into(),
    ];
    let overlay = match operation {
        Operation::Place => {
            let key = "slam_origin_in_obv";
            let pose = input
                .get(key)
                .ok_or_else(|| ApiError::bad("Missing slam_origin_in_obv"))?;
            pose_arg(&mut args, pose, key, "--slam-obv")?;
            let (pgm, yaml) = map_files(input.get("map"), &dir.join("map"))?;
            args.extend(["--pgm".into(), pgm.into(), "--yaml".into(), yaml.into()]);
            None
        }
        Operation::Align => {
            grid_arg(&mut args, input, "reference", true)?;
            grid_arg(&mut args, input, "moving", false)?;
            for prefix in ["reference", "moving"] {
                let (pgm, yaml) = map_files(input.get(prefix), &dir.join(prefix))?;
                args.extend([
                    format!("--{prefix}-pgm").into(),
                    pgm.into(),
                    format!("--{prefix}-yaml").into(),
                    yaml.into(),
                ]);
            }
            if input.contains_key("config_yaml") {
                let config = dir.join("alignment.yaml");
                fs::write(&config, yaml(input.get("config_yaml"), "config_yaml")?)
                    .map_err(ApiError::internal)?;
                args.extend(["--config".into(), config.into()]);
            }
            let path = dir.join("overlay.png");
            args.extend(["--overlay".into(), path.clone().into()]);
            Some(path)
        }
    };
    Ok(Job {
        _work: work,
        args,
        result,
        overlay,
    })
}

fn read_outputs(job: Job) -> Result<Value, ApiError> {
    let bytes = fs::read(&job.result).map_err(ApiError::internal)?;
    let mut result: Object = serde_json::from_slice(&bytes).map_err(ApiError::internal)?;
    if let Some(path) = &job.overlay {
        let png = fs::read(path).map_err(ApiError::internal)?;
        result.insert("overlay_png_base64".into(), STANDARD.encode(png).into());
    }
    Ok(Value::Object(result))
}

pub async fn run(binary: &Path, operation: Operation, payload: Value) -> Result<Value, ApiError> {
    let job = spawn_blocking(move || prepare(operation, payload))
        .await
        .map_err(ApiError::internal)??;
    let output = timeout(
        Duration::from_secs(120),
        Command::new(binary)
            .args(&job.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            "C++ solver exceeded 120 seconds",
        )
    })?
    .map_err(ApiError::internal)?;
    match output.status.code() {
        Some(0 | 2 | 3) => spawn_blocking(move || read_outputs(job))
            .await
            .map_err(ApiError::internal)?,
        Some(1) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let message: String = stderr.trim().chars().take(2000).collect();
            let message = if message.is_empty() {
                "Solver rejected inputs".into()
            } else {
                message
            };
            Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message))
        }
        _ => Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "C++ solver failed",
        )),
    }
}
