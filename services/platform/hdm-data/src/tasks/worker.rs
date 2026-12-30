use super::*;
mod spatial;
pub(super) fn spatial_worker() -> bool {
    std::env::var("HDM_SPATIAL_ROLE").as_deref() == Ok("worker")
}
use reqwest::{
    multipart::{Form, Part},
    Method, RequestBuilder,
};
use tokio::time::{sleep, timeout};
// Internal cancellation outcome. Never published as a task error.
fn cancelled() -> ErrCode {
    StatusCode::from_u16(499).expect("valid client cancellation code")
}
const LOST: ErrCode = StatusCode::PRECONDITION_FAILED;
#[derive(sqlx::FromRow)]
struct Job {
    id: Uuid,
    principal: String,
    lease: Uuid,
    remote: Option<String>,
    spec: String,
    attempt: i32,
    dispatch_id: Uuid,
    failures: i32,
}
async fn claim(a: &App) -> Res<Option<Job>> {
    let mut tx = a.db.begin().await.map_err(db)?;
    let Some(id) = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM hdm.tasks WHERE
        ((spec->>'algorithm'=$1)=$2) AND ((status='QUEUED' AND due<=now()) OR
        (status='RUNNING' AND lease_until<=now())) ORDER BY cancelled DESC,priority DESC,due,id
        LIMIT 1 FOR UPDATE SKIP LOCKED",
    )
    .bind(SPATIAL)
    .bind(spatial_worker())
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    else {
        return Ok(None);
    };
    let old=sqlx::query("UPDATE hdm.task_attempts SET ended_at=now(),outcome='LEASE_EXPIRED' WHERE task=$1 AND ended_at IS NULL").bind(id).execute(&mut *tx).await.map_err(db)?;
    if old.rows_affected() > 0 {
        event(&mut tx, id, "LEASE_EXPIRED").await?;
        let failures: i32 = sqlx::query_scalar(
            "UPDATE hdm.tasks SET failures=failures+1 WHERE id=$1 RETURNING failures",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        if failures >= 3 {
            let remote:Option<String>=sqlx::query_scalar("UPDATE hdm.tasks SET status=CASE WHEN cancelled THEN 'CANCELLED' ELSE 'FAILED' END,stage='lease_exhausted',error_code=504,lease=NULL,lease_until=NULL,finished_at=now() WHERE id=$1 RETURNING coalesce(remote,CASE WHEN spec->>'algorithm'='point-cloud-deviation' THEN 'dev-' ELSE '' END || dispatch_id::text)").bind(id).fetch_one(&mut *tx).await.map_err(db)?;
            if let Some(r) = remote.filter(|_| !spatial_worker()) {
                cleanup::enqueue(&mut tx, id, &r, true).await?
            }
            event(&mut tx, id, "LEASE_EXHAUSTED").await?;
            tx.commit().await.map_err(db)?;
            return Ok(None);
        }
    }
    let job: Job = sqlx::query_as(include_str!("claim.sql"))
        .bind(id)
        .bind(Uuid::new_v4())
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    sqlx::query("INSERT INTO hdm.task_attempts(task,attempt) VALUES($1,$2)")
        .bind(id)
        .bind(job.attempt)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    event(&mut tx, id, "CLAIMED").await?;
    tx.commit().await.map_err(db)?;
    Ok(Some(job))
}
struct Work<'a> {
    a: &'a App,
    j: &'a Job,
    i: Submit,
}
async fn send(r: RequestBuilder) -> Res<reqwest::Response> {
    let res = r.send().await.map_err(|_| BUSY)?;
    if res.status().is_success() {
        Ok(res)
    } else {
        Err(res.status())
    }
}
async fn json_body(r: RequestBuilder) -> Res<Value> {
    let v: Value = send(r).await?.json().await.map_err(|_| BUSY)?;
    Ok(v.get("data").cloned().unwrap_or(v))
}
async fn bytes(r: RequestBuilder, limit: usize) -> Res<Vec<u8>> {
    let mut resp = send(r).await?;
    let mut b = vec![];
    while let Some(c) = resp.chunk().await.map_err(|_| BUSY)? {
        if b.len() + c.len() > limit {
            return Err(LARGE);
        }
        b.extend_from_slice(&c);
    }
    Ok(b)
}
impl Work<'_> {
    fn file(&self, m: Method, path: &str) -> RequestBuilder {
        self.a
            .http
            .request(m, format!("{}{path}", self.a.center))
            .bearer_auth(&self.a.token)
            .header("x-hdm-owner", &self.j.principal)
    }
    fn auth(&self, r: RequestBuilder) -> RequestBuilder {
        r.header("x-consumer-username", &self.j.principal)
            .header("x-platform-auth", "jwt")
    }
    fn api(&self, m: Method, path: &str) -> RequestBuilder {
        let base = self
            .a
            .endpoint(&self.i.algorithm, self.i.version.as_deref());
        self.auth(self.a.http.request(m, format!("{base}/tasks{path}")))
    }
    async fn pulse(&self) -> Res<()> {
        let (cancel,allowed):(bool,bool)=sqlx::query_as("UPDATE hdm.tasks t SET lease_until=now()+interval '30 seconds' WHERE id=$1 AND lease=$2 AND lease_until>clock_timestamp() RETURNING cancelled,EXISTS(SELECT FROM hdm.members m WHERE m.project=t.project AND m.principal=t.principal AND role IN ('editor','owner'))").bind(self.j.id).bind(self.j.lease).fetch_optional(&self.a.db).await.map_err(db)?.ok_or(LOST)?;
        if cancel {
            return Err(cancelled());
        }
        if !allowed {
            return Err(StatusCode::FORBIDDEN);
        }
        Ok(())
    }
    fn delivery(&self) -> String {
        if self.i.algorithm == DEV {
            format!("dev-{}", self.j.dispatch_id)
        } else {
            self.j.dispatch_id.to_string()
        }
    }
    async fn dispatch(&self) -> Res<String> {
        let inputs: Vec<(String, Uuid, String)> =
            sqlx::query_as("SELECT name,file_id,sha256 FROM hdm.task_inputs WHERE task=$1")
                .bind(self.j.id)
                .fetch_all(&self.a.db)
                .await
                .map_err(db)?;
        let mut meta = json!({"algorithm":self.i.algorithm,"version":self.i.version,"parameters":self.i.parameters});
        let base = self
            .a
            .endpoint(&self.i.algorithm, self.i.version.as_deref());
        let mut r = self.auth(
            self.a
                .http
                .post(format!("{base}/internal/tasks/{}", self.j.dispatch_id)),
        );
        if self.i.algorithm == DEV {
            meta.as_object_mut().unwrap().remove("version");
            meta["project_id"] = json!(self.i.project_id);
            meta["aligned_in_metres"] = json!(true);
            for (k, f, _) in inputs {
                meta[k] = json!(f)
            }
            r = r.json(&meta);
        } else {
            let mut form = Form::new();
            for (k, f, sha) in inputs {
                let b = bytes(
                    self.file(Method::GET, &format!("/files/{f}/content")),
                    31 << 20,
                )
                .await?;
                if digest(&b) != sha {
                    return Err(INVALID);
                }
                if k == "request" {
                    let request: Value = serde_json::from_slice(&b).map_err(|_| INVALID)?;
                    meta["inputs"] = json!({"request":request});
                } else {
                    form = form.part(k, Part::bytes(b).file_name("input"))
                }
            }
            r = if meta["inputs"].is_object() {
                r.json(&meta)
            } else {
                r.multipart(form.text("task", meta.to_string()))
            };
        }
        self.pulse().await?;
        // A proxy error before acknowledgement is ambiguous. Reuse the same
        // delivery id instead of issuing a second independent calculation.
        let v = json_body(r)
            .await
            .map_err(|e| if e.is_server_error() { BUSY } else { e })?;
        let id = v["task_id"]
            .as_str()
            .filter(|s| Uuid::parse_str(s.trim_start_matches("dev-")).is_ok())
            .ok_or(BUSY)?
            .to_owned();
        if id != self.delivery() {
            return Err(INVALID);
        }
        let updated = sqlx::query(
            "UPDATE hdm.tasks SET remote=$3 WHERE id=$1 AND lease=$2 AND lease_until>clock_timestamp()",
        )
        .bind(self.j.id)
        .bind(self.j.lease)
        .bind(&id)
        .execute(&self.a.db)
        .await
        .map_err(db)?;
        if updated.rows_affected() != 1 {
            // Another lease can already own this delivery. Never cancel it here.
            return Err(LOST);
        }
        Ok(id)
    }
    async fn archive(&self, name: &str, b: Vec<u8>) -> Res<Uuid> {
        self.archive_stream(name, b.len(), digest(&b), std::io::Cursor::new(b))
            .await
    }
    async fn archive_stream(
        &self,
        name: &str,
        size: usize,
        sha: String,
        mut reader: impl std::io::Read + Send,
    ) -> Res<Uuid> {
        self.pulse().await?;
        let p = self.i.project_id;
        let filename = format!("{}-{name}", self.j.id);
        let existing:Option<(Uuid,String)>=sqlx::query_as("SELECT id,state FROM hdm.project_files WHERE project=$1 AND uploader=$2 AND name=$3 AND sha256=$4 AND state IN ('ready','verifying','uploading') ORDER BY created_at DESC LIMIT 1").bind(p).bind(&self.j.principal).bind(&filename).bind(&sha).fetch_optional(&self.a.db).await.map_err(db)?;
        let (id, state) = if let Some(row) = existing {
            row
        } else {
            let v = json_body(
                self.file(Method::POST, &format!("/projects/{p}/files"))
                    .json(&json!({"name":filename,"size":size,"sha256":sha})),
            )
            .await?;
            (
                serde_json::from_value(v["id"].clone()).map_err(|_| BUSY)?,
                String::from("uploading"),
            )
        };
        if state == "uploading" {
            for (index, offset) in (0..size).step_by(MAX).enumerate() {
                let mut part = vec![0; MAX.min(size - offset)];
                reader.read_exact(&mut part).map_err(|_| BUSY)?;
                send(
                    self.file(Method::PUT, &format!("/files/{id}/parts/{}", index + 1))
                        .header("x-part-sha256", digest(&part))
                        .body(part),
                )
                .await?;
            }
            send(self.file(Method::POST, &format!("/files/{id}/complete"))).await?;
        }
        loop {
            let v = json_body(self.file(Method::GET, &format!("/files/{id}"))).await?;
            match v["state"].as_str() {
                Some("ready") => return Ok(id),
                Some("verifying") => sleep(Duration::from_millis(500)).await,
                _ => return Err(INVALID),
            }
        }
    }
    async fn execute(&self) -> Res<Value> {
        self.pulse().await?;
        if self.i.algorithm == SPATIAL {
            return self.spatial().await;
        }
        let remote = match &self.j.remote {
            Some(r) => r.clone(),
            None => self.dispatch().await?,
        };
        let path = format!("/{remote}");
        let quality = loop {
            let v = json_body(self.api(Method::GET, &path)).await.map_err(|e| {
                if e == MISS {
                    StatusCode::GONE
                } else if e.is_server_error() {
                    BUSY
                } else {
                    e
                }
            })?;
            match v["status"].as_str() {
                Some("SUCCEEDED") => break v["quality_status"].clone(),
                Some("FAILED" | "TIMEOUT") => {
                    let code = ErrCode::from_u16(
                        v["error"]["http_status"]
                            .as_u64()
                            .or(v["error"]["status"].as_u64())
                            .unwrap_or(422) as u16,
                    )
                    .unwrap_or(INVALID);
                    return Err(
                        if code.is_server_error() || code == StatusCode::TOO_MANY_REQUESTS {
                            StatusCode::BAD_GATEWAY
                        } else {
                            code
                        },
                    );
                }
                Some("CANCELLED") => return Err(cancelled()),
                Some("RUNNING" | "QUEUED") => {}
                _ => return Err(BUSY),
            }
            let stage = v["stage"].as_str().unwrap_or("running");
            let progress = v["progress"].as_i64().unwrap_or(0).clamp(0, 99) as i32;
            sqlx::query("UPDATE hdm.tasks SET stage=$3,progress=$4 WHERE id=$1 AND lease=$2 AND lease_until>clock_timestamp() AND (stage<>$3 OR progress<>$4)").bind(self.j.id).bind(self.j.lease).bind(stage).bind(progress).execute(&self.a.db).await.map_err(db)?;
            sleep(Duration::from_millis(700)).await;
        };
        let v = json_body(self.api(Method::GET, &format!("{path}/results")))
            .await
            .map_err(|e| {
                if e == MISS {
                    StatusCode::GONE
                } else if e.is_server_error() {
                    BUSY
                } else {
                    e
                }
            })?;
        if self.i.algorithm == DEV {
            let mut out = json!({"files":v["files"],"report_file_id":v["report_file_id"]});
            if self.i.version.as_deref() == Some("2.0.0") {
                for field in [
                    "version",
                    "distance",
                    "reference_points",
                    "valid",
                    "skipped",
                    "inside",
                    "boundary",
                    "outside",
                    "selected",
                    "noise",
                    "statistics",
                    "unassociated",
                    "measured",
                    "review_required",
                    "cluster_count",
                    "faces",
                    "clusters",
                ] {
                    out[field] = v[field].clone();
                }
                out["quality_status"] = json!("NEEDS_REVIEW");
            }
            return Ok(out);
        }
        let mut files = json!({});
        if let Some(map) = v["files"].as_object() {
            for (name, url) in map {
                let (base, prefix) = match (self.i.algorithm.as_str(), name.as_str()) {
                    (
                        "point-cloud-registration",
                        "aligned.pcd" | "overlay.pcd" | "deviation.pcd",
                    ) => (&self.a.reg, "/api/point-cloud-registration"),
                    ("obv-pcd", "model.pcd") => (&self.a.bim, "/api/obv-pcd"),
                    _ => continue,
                };
                let suffix = url
                    .as_str()
                    .and_then(|s| s.strip_prefix(prefix))
                    .filter(|s| s.starts_with("/v1/jobs/") && !s.contains("..") && !s.contains('?'))
                    .ok_or(INVALID)?;
                let data = bytes(
                    self.auth(self.a.http.get(format!("{base}{suffix}"))),
                    128 << 20,
                )
                .await?;
                files[name] = json!(self.archive(name, data).await?);
            }
        }
        let report = json!({"task_id":self.j.id,"algorithm":self.i.algorithm,"version":self.i.version,"quality_status":quality,"files":files,"result":v["result"]});
        let id = self
            .archive("report.json", report.to_string().into_bytes())
            .await?;
        Ok(json!({"files":files,"report_file_id":id,"quality_status":quality}))
    }

    async fn finish(&self, mut result: Res<Value>) -> Res<()> {
        let id = self.j.id;
        let mut tx = self.a.db.begin().await.map_err(db)?;
        let (cancel,remote):(bool,Option<String>)=sqlx::query_as("SELECT cancelled,remote FROM hdm.tasks WHERE id=$1 AND lease=$2 AND lease_until>clock_timestamp() FOR UPDATE").bind(id).bind(self.j.lease).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(LOST)?;
        if cancel {
            result = Err(cancelled())
        }
        if result.is_ok() {
            let role: Option<String> = sqlx::query_scalar(
                "SELECT role FROM hdm.members WHERE project=$1 AND principal=$2 FOR SHARE",
            )
            .bind(self.i.project_id)
            .bind(&self.j.principal)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
            if !matches!(role.as_deref(), Some("editor" | "owner")) {
                result = Err(StatusCode::FORBIDDEN)
            }
        }
        let mut values = vec![];
        if let Ok(v) = &result {
            let mut files = v["files"].clone();
            files["report.json"] = v["report_file_id"].clone();
            for (name, f) in files.as_object().ok_or(INVALID)? {
                let file: Uuid = serde_json::from_value(f.clone()).map_err(|_| INVALID)?;
                match ready(&mut tx, self.i.project_id, file).await {
                    Ok((sha, _)) => values.push((name.clone(), file, sha)),
                    Err(e) => {
                        result = Err(e);
                        break;
                    }
                }
            }
        }
        let err = result.as_ref().err().copied();
        let retry = err.is_some_and(|e| {
            e.is_server_error() || matches!(e, StatusCode::TOO_MANY_REQUESTS | StatusCode::GONE)
        }) && self.j.failures < 2;
        let state = if retry {
            "QUEUED"
        } else if err == Some(cancelled()) {
            "CANCELLED"
        } else if err.is_some() {
            "FAILED"
        } else {
            "SUCCEEDED"
        };
        let mut hashes = json!({});
        if result.is_ok() {
            for (name, file, sha) in values {
                hashes[&name] = json!(sha);
                sqlx::query("INSERT INTO hdm.task_outputs VALUES($1,$2,$3,$4)")
                    .bind(id)
                    .bind(name)
                    .bind(file)
                    .bind(sha)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
            }
        }
        let out = result.ok().map(|mut v| {
            v["sha256"] = hashes;
            v
        });
        let quality = out.as_ref().and_then(|v| v["quality_status"].as_str());
        let reset = matches!(
            err,
            Some(StatusCode::BAD_GATEWAY | StatusCode::GONE | StatusCode::GATEWAY_TIMEOUT)
        );
        let published = sqlx::query(include_str!("publish.sql"))
            .bind(id)
            .bind(state)
            .bind(out.as_ref().map(Value::to_string))
            .bind(quality)
            .bind(
                err.filter(|e| *e != cancelled())
                    .map(|e| i32::from(e.as_u16())),
            )
            .bind(reset)
            .bind(self.j.lease)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        if published.rows_affected() != 1 {
            return Err(LOST);
        }
        if self.i.algorithm != SPATIAL
            && (!retry || reset)
            && (err.is_some() || self.i.algorithm != DEV)
        {
            cleanup::enqueue(
                &mut tx,
                id,
                &remote.unwrap_or_else(|| self.delivery()),
                err.is_some(),
            )
            .await?;
        }
        let outcome = if retry { "AUTO_RETRY" } else { state };
        sqlx::query(
            "UPDATE hdm.task_attempts SET ended_at=now(),outcome=$3 WHERE task=$1 AND attempt=$2",
        )
        .bind(id)
        .bind(self.j.attempt)
        .bind(outcome)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        event(&mut tx, id, outcome).await?;
        tx.commit().await.map_err(db)?;
        Ok(())
    }
    async fn process(&self) -> Res<()> {
        let watch = async {
            loop {
                sleep(Duration::from_secs(2)).await;
                if let Err(e) = self.pulse().await {
                    return Err(e);
                }
            }
        };
        let result = tokio::select! {r=timeout(Duration::from_secs(2100),self.execute())=>r.unwrap_or(Err(StatusCode::GATEWAY_TIMEOUT)),e=watch=>e};
        self.finish(result).await
    }
}
pub(super) async fn run(a: App) {
    let mut last_sweep = None;
    loop {
        if spatial_worker()
            && last_sweep.is_none_or(|t: std::time::Instant| t.elapsed().as_secs() >= 300)
        {
            if spatial::sweep(&a).await.is_err() {
                eprintln!("spatial cache sweep deferred");
            }
            last_sweep = Some(std::time::Instant::now());
        }
        match claim(&a).await {
            Ok(Some(j)) => match serde_json::from_str(&j.spec) {
                Ok(i) => {
                    if let Err(e) = (Work { a: &a, j: &j, i }).process().await {
                        eprintln!("task completion deferred {e}")
                    }
                }
                Err(_) => eprintln!("invalid saved task schema"),
            },
            _ => sleep(Duration::from_millis(750)).await,
        }
    }
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires disposable hdm_test"]
async fn recovery_and_fencing() {
    let (db, p, f) = crate::lab::fixture().await;
    let a = App {
        db: db.clone(),
        http: reqwest::Client::new(),
        center: String::new(),
        token: String::new(),
        adapter: String::new(),
        dev: String::new(),
        inspection: String::new(),
        reg: String::new(),
        bim: String::new(),
    };
    let mut h = HeaderMap::new();
    h.insert("x-consumer-username", "jwt:lab".parse().unwrap());
    h.insert("x-platform-auth", "jwt".parse().unwrap());
    h.insert("idempotency-key", "repeat".parse().unwrap());
    let payload = json!({"algorithm":"workface-split","project_id":p,"inputs":{"request":f}});
    let run = || {
        submit(
            State(a.clone()),
            h.clone(),
            Json(serde_json::from_value(payload.clone()).unwrap()),
        )
    };
    let (first, again) = tokio::join!(run(), run());
    let id: Uuid = serde_json::from_value(first.unwrap().1 .0["data"]["task_id"].clone()).unwrap();
    assert_eq!(again.unwrap().1 .0["data"]["task_id"], json!(id));
    let (one, two) = tokio::join!(claim(&a), claim(&a));
    let jobs: Vec<_> = [one.unwrap(), two.unwrap()].into_iter().flatten().collect();
    assert_eq!(jobs.len(), 1);
    let stale = &jobs[0];
    let expire = || {
        sqlx::query("UPDATE hdm.tasks SET lease_until=now()-interval '1 minute' WHERE id=$1")
            .bind(id)
            .execute(&db)
    };
    expire().await.unwrap();
    let j = claim(&a).await.unwrap().unwrap();
    assert_eq!(j.dispatch_id, stale.dispatch_id);
    assert_ne!(j.lease, stale.lease);
    let input = || serde_json::from_value(payload.clone()).unwrap();
    let old = Work {
        a: &a,
        j: stale,
        i: input(),
    };
    let new = Work {
        a: &a,
        j: &j,
        i: input(),
    };
    assert_eq!(old.pulse().await.unwrap_err(), LOST);
    assert_eq!(old.finish(Err(INVALID)).await.unwrap_err(), LOST);
    assert!(
        sqlx::query("UPDATE hdm.project_files SET state='trashed' WHERE id=$1")
            .bind(f)
            .execute(&db)
            .await
            .is_err()
    );
    let report = crate::lab::file(&db, p, "ready").await;
    let result = json!({"files":{},"report_file_id":report});
    new.finish(Ok(result.clone())).await.unwrap();
    assert_eq!(new.finish(Ok(result)).await.unwrap_err(), LOST);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM hdm.task_outputs WHERE task=$1")
            .bind(id)
            .fetch_one(&db)
            .await
            .unwrap(),
        1
    );
    h.insert("idempotency-key", "cancel".parse().unwrap());
    let id: Uuid = serde_json::from_value(
        submit(State(a.clone()), h.clone(), Json(input()))
            .await
            .unwrap()
            .1
             .0["data"]["task_id"]
            .clone(),
    )
    .unwrap();
    let j = claim(&a).await.unwrap().unwrap();
    let _ = change(a.clone(), h.clone(), id, false).await.unwrap();
    Work {
        a: &a,
        j: &j,
        i: input(),
    }
    .finish(Ok(json!({})))
    .await
    .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM hdm.tasks WHERE id=$1")
            .bind(id)
            .fetch_one(&db)
            .await
            .unwrap(),
        "CANCELLED"
    );
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT cancel FROM hdm.task_cleanup WHERE task=$1")
            .bind(id)
            .fetch_one(&db)
            .await
            .unwrap()
    );
    let _ = change(a.clone(), h, id, true).await.unwrap();
    for _ in 0..3 {
        let r = claim(&a).await.unwrap().unwrap();
        assert_ne!(r.dispatch_id, j.dispatch_id);
        sqlx::query("UPDATE hdm.tasks SET lease_until=now()-interval '1 minute' WHERE id=$1")
            .bind(id)
            .execute(&db)
            .await
            .unwrap();
    }
    assert!(claim(&a).await.unwrap().is_none());
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM hdm.tasks WHERE id=$1")
            .bind(id)
            .fetch_one(&db)
            .await
            .unwrap(),
        "FAILED"
    );
}
