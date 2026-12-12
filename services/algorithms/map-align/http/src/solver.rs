use crate::{ApiError, Upload};
use axum::http::StatusCode;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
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
    Ok(data)
}

fn validate_pgm(data: &[u8]) -> Result<(), ApiError> {
    let mut header = data;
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
    Ok(())
}

fn map_files(
    value: Option<&Value>,
    dir: &Path,
    binary: Option<Vec<u8>>,
    hash: Option<&mut Sha256>,
) -> Result<(PathBuf, PathBuf), ApiError> {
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
    let pgm = match binary {
        Some(data) => data,
        None => pgm_bytes(map.get("pgm_base64"))?,
    };
    validate_pgm(&pgm)?;
    let metadata = yaml(map.get("yaml_text"), "yaml_text")?;
    if let Some(hash) = hash {
        for part in [name.as_bytes(), metadata.as_bytes(), pgm.as_slice()] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part);
        }
    }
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
    message: Vec<u8>,
    result: PathBuf,
    overlay: Option<PathBuf>,
}

fn prepare(operation: Operation, mut upload: Upload, cache: bool) -> Result<Job, ApiError> {
    let input = object(Some(&upload.payload), "request")?;
    let mut digest = Sha256::new();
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
            let (pgm, yaml) = map_files(input.get("map"), &dir.join("map"), None, None)?;
            args.extend(["--pgm".into(), pgm.into(), "--yaml".into(), yaml.into()]);
            None
        }
        Operation::Align => {
            grid_arg(&mut args, input, "reference", true)?;
            grid_arg(&mut args, input, "moving", false)?;
            for prefix in ["reference", "moving"] {
                let (pgm, yaml) = map_files(
                    input.get(prefix),
                    &dir.join(prefix),
                    upload.files.remove(prefix),
                    (cache && prefix == "reference").then_some(&mut digest),
                )?;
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
    let key = if cache && matches!(operation, Operation::Align) {
        format!("{:x}", digest.finalize())
    } else {
        String::new()
    };
    let mut command = vec![key];
    for arg in args {
        command.push(
            arg.into_string()
                .map_err(|_| ApiError::internal("Non-UTF8 job path"))?,
        );
    }
    let mut message = serde_json::to_vec(&command).map_err(ApiError::internal)?;
    message.push(b'\n');
    Ok(Job {
        _work: work,
        message,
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

struct Worker {
    _live: algo_runtime::Live,
    last: std::time::Instant,
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Worker {
    fn start(binary: &Path) -> std::io::Result<Self> {
        let mut child = Command::new(binary)
            .arg("worker")
            .env("ALGO_PROGRESS", "1")
            .env(
                "OBV_SOLVER_THREADS",
                algo_runtime::config().threads.to_string(),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Ok(Self {
            _live: algo_runtime::Live::new(),
            last: std::time::Instant::now(),
            child,
            input,
            output,
        })
    }

    async fn exchange(
        &mut self,
        job: &Job,
        progress: &algo_runtime::Progress,
    ) -> std::io::Result<String> {
        self.input.write_all(&job.message).await?;
        let mut line = String::new();
        loop {
            line.clear();
            self.output.read_line(&mut line).await?;
            match line.trim() {
                "matching" => progress.set("matching", 35),
                "overlay" => progress.set("overlay", 90),
                _ => break,
            }
        }
        self.last = std::time::Instant::now();
        Ok(line)
    }
}

pub struct Pool {
    binary: PathBuf,
    cache: bool,
    idle: Mutex<Vec<Worker>>,
}

impl Pool {
    pub fn new(binary: PathBuf, cache: bool) -> Self {
        Self {
            binary,
            cache,
            idle: Mutex::new(Vec::new()),
        }
    }

    pub fn maintain(&self) {
        let mut idle = self.idle.lock().unwrap();
        let c = algo_runtime::config();
        let mut i = 0;
        idle.retain_mut(|w| {
            if !matches!(w.child.try_wait(), Ok(None)) {
                return false;
            }
            i += 1;
            i <= c.min || w.last.elapsed() < c.idle
        });
        while algo_runtime::LIVE.load(std::sync::atomic::Ordering::Relaxed) < c.min {
            if let Ok(w) = Worker::start(&self.binary) {
                idle.push(w)
            } else {
                break;
            }
        }
    }
    pub async fn run(
        &self,
        operation: Operation,
        upload: Upload,
        progress: &algo_runtime::Progress,
    ) -> Result<(Value, &'static str), ApiError> {
        let cache = self.cache;
        let job = spawn_blocking(move || prepare(operation, upload, cache))
            .await
            .map_err(ApiError::internal)??;
        // The HTTP semaphore bounds active workers. A cancelled or timed-out
        // exchange drops its child, so a later job cannot read a stale reply.
        let idle = self.idle.lock().unwrap().pop();
        let mut worker = if let Some(mut worker) = idle {
            if worker
                .child
                .try_wait()
                .map_err(ApiError::internal)?
                .is_some()
            {
                worker = Worker::start(&self.binary).map_err(ApiError::internal)?;
            }
            worker
        } else {
            Worker::start(&self.binary).map_err(ApiError::internal)?
        };
        let timer = crate::metrics::solving();
        let reply = timeout(Duration::from_secs(120), worker.exchange(&job, progress))
            .await
            .map_err(|_| {
                ApiError::new(
                    StatusCode::GATEWAY_TIMEOUT,
                    "C++ solver exceeded 120 seconds",
                )
            })?
            .map_err(ApiError::internal)?;
        drop(timer);
        let (status, detail) = reply
            .trim_end()
            .split_once(' ')
            .ok_or_else(|| ApiError::internal("Worker exited"))?;
        if status == "1" {
            self.idle.lock().unwrap().push(worker);
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                detail.chars().take(2000).collect::<String>(),
            ));
        }
        let cache_status = match (status, detail) {
            ("0" | "2" | "3", "hit") => "hit",
            ("0" | "2" | "3", "miss") => "miss",
            ("0" | "2" | "3", "off") => "off",
            _ => return Err(ApiError::internal("Invalid worker response")),
        };
        self.idle.lock().unwrap().push(worker);
        let value = spawn_blocking(move || read_outputs(job))
            .await
            .map_err(ApiError::internal)??;
        Ok((value, cache_status))
    }
}
