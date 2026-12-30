use super::*;
use std::{
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Path as DiskPath, PathBuf},
    process::{Child, Command, Stdio},
    time::SystemTime,
};

// One executor owns this private volume. Cache entries are never client paths.
const ROOT: &str = "/var/lib/hdm-spatial";
const CAP: u64 = 4 << 30;
struct Workspace(PathBuf);
impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn io<T>(r: std::io::Result<T>) -> Res<T> {
    r.map_err(|_| BUSY)
}
async fn kernel(dir: &DiskPath, args: Vec<String>) -> Res<()> {
    let mut child = Running(io(Command::new("/usr/local/bin/hdm-spatial")
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn())?);
    loop {
        if let Some(exit) = io(child.0.try_wait())? {
            return match exit.code() {
                Some(0) => Ok(()),
                Some(2) => Err(INVALID),
                Some(3) => Err(LARGE),
                _ => Err(BUSY),
            };
        }
        sleep(Duration::from_millis(100)).await;
    }
}
async fn trim(a: &App, reserve: u64, clean: bool) -> Res<()> {
    let mut items = vec![];
    let mut sum = reserve;
    for entry in io(fs::read_dir(ROOT))? {
        let file = io(entry)?;
        let path = file.path();
        let name = file.file_name().to_string_lossy().into_owned();
        if clean && name.starts_with("job-") && io(file.file_type())?.is_dir() {
            io(fs::remove_dir_all(path))?;
            continue;
        }
        if !name.starts_with("v1_") || !name.ends_with(".db") || !io(file.file_type())?.is_file() {
            continue;
        }
        let meta = io(file.metadata())?;
        let modified = io(meta.modified())?;
        if clean {
            let Some(id) = name.split('_').nth(2).and_then(|x| Uuid::parse_str(x).ok()) else {
                continue;
            };
            let active: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM hdm.project_files WHERE id=$1 AND state='ready')",
            )
            .bind(id)
            .fetch_one(&a.db)
            .await
            .map_err(db)?;
            if !active || modified.elapsed().unwrap_or_default().as_secs() >= 86400 {
                io(fs::remove_file(path))?;
                continue;
            }
        }
        sum += meta.len();
        items.push((modified, path, meta.len()));
    }
    items.sort();
    for (_, path, len) in items {
        if sum <= CAP {
            break;
        }
        io(fs::remove_file(path))?;
        sum -= len;
    }
    if sum > CAP {
        return Err(LARGE);
    }
    Ok(())
}
pub(super) async fn sweep(a: &App) -> Res<()> {
    trim(a, 0, true).await
}

impl Work<'_> {
    async fn stage(&self, name: &str, n: i32) -> Res<()> {
        self.pulse().await?;
        let rows=sqlx::query("UPDATE hdm.tasks SET stage=$3,progress=$4 WHERE id=$1 AND lease=$2 AND lease_until>clock_timestamp()")
            .bind(self.j.id).bind(self.j.lease).bind(name).bind(n).execute(&self.a.db).await.map_err(db)?;
        if rows.rows_affected() != 1 {
            return Err(LOST);
        }
        Ok(())
    }
    async fn output(&self, dir: &DiskPath, name: &str) -> Res<Uuid> {
        let mut f = io(File::open(dir.join(name)))?;
        let mut h = Sha256::new();
        let mut buf = vec![0; 1 << 20];
        loop {
            let n = io(f.read(&mut buf))?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            tokio::task::yield_now().await;
        }
        io(f.rewind())?;
        self.archive_stream(
            name,
            io(f.metadata())?.len() as usize,
            format!("{:x}", h.finalize()),
            f,
        )
        .await
    }
    pub(super) async fn spatial(&self) -> Res<Value> {
        let p = Spatial::parse(&self.i)?;
        let (file, sha, size): (Uuid, String, i64) = sqlx::query_as(
            "SELECT f.id,f.sha256,f.size_bytes FROM hdm.task_inputs i JOIN hdm.project_files f
             ON f.id=i.file_id AND f.sha256=i.sha256 WHERE i.task=$1 AND i.name='cloud'
             AND f.project=$2 AND f.state='ready'",
        )
        .bind(self.j.id)
        .bind(self.i.project_id)
        .fetch_optional(&self.a.db)
        .await
        .map_err(db)?
        .ok_or(MISS)?;
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(INVALID);
        }
        // Authorize through the file service even on a cache hit.
        let status = json_body(self.file(Method::GET, &format!("/files/{file}"))).await?;
        if status["state"] != "ready" || status["sha256"] != sha {
            return Err(CONFLICT);
        }
        let key = format!(
            "{ROOT}/v1_{}_{file}_{sha}_{}.db",
            self.i.project_id, p.tile_m
        );
        let cache = DiskPath::new(&key);
        let dir = Workspace(DiskPath::new(ROOT).join(format!("job-{}", self.j.lease)));
        io(fs::create_dir(&dir.0))?;
        let hit = cache.is_file();
        if !hit {
            self.stage("download", 5).await?;
            let input = dir.0.join("input.pcd");
            let mut dst = io(File::create(&input))?;
            let mut hash = Sha256::new();
            for (i, pos) in (0..size as usize).step_by(MAX).enumerate() {
                let n = MAX.min(size as usize - pos);
                let buf = bytes(
                    self.file(Method::GET, &format!("/files/{file}/parts/{}", i + 1)),
                    n,
                )
                .await?;
                if buf.len() != n {
                    return Err(INVALID);
                }
                hash.update(&buf);
                io(dst.write_all(&buf))?;
            }
            drop(dst);
            if format!("{:x}", hash.finalize()) != sha {
                return Err(INVALID);
            }
            self.stage("index", 25).await?;
            kernel(
                &dir.0,
                vec![
                    "build".into(),
                    "input.pcd".into(),
                    "new.db".into(),
                    p.tile_m.to_string(),
                ],
            )
            .await?;
            io(fs::remove_file(input))?;
            let built = dir.0.join("new.db");
            let f = io(File::open(&built))?;
            io(f.sync_all())?;
            trim(self.a, io(f.metadata())?.len(), false).await?;
            io(fs::rename(built, cache))?;
        }
        self.stage("clip", 65).await?;
        let mut args = vec!["query".into(), key.clone(), p.lod.to_string()];
        args.extend(
            p.roi
                .unwrap_or([-1e7, -1e7, -1e7, 1e7, 1e7, 1e7])
                .map(|n| n.to_string()),
        );
        if let Err(e) = kernel(&dir.0, args).await {
            if hit {
                let _ = fs::remove_file(cache);
            }
            return Err(e);
        }
        io(io(File::open(cache))?.set_modified(SystemTime::now()))?;
        let mut report: Value = serde_json::from_slice(&io(fs::read(dir.0.join("stats.json")))?)
            .map_err(|_| INVALID)?;
        self.stage("archive", 80).await?;
        let mut files = json!({});
        for name in ["cloud.pcd", "tiles.csv"] {
            files[name] = json!(self.output(&dir.0, name).await?);
        }
        report["cache"] = json!(if hit { "hit" } else { "miss" });
        report["roi"] = json!(p.roi);
        report["source"] = json!(file);
        report["source_sha256"] = json!(sha);
        report["version"] = json!("1.0.0");
        report["files"] = files;
        report["report_file_id"] = json!(
            self.archive("report.json", report.to_string().into_bytes())
                .await?
        );
        Ok(report)
    }
}
