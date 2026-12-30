//! Durable cleanup of private upstream jobs. Only committed outcomes may enqueue.
use super::*;
impl App {
    pub(super) fn endpoint(&self, algorithm: &str, version: Option<&str>) -> &str {
        match (algorithm, version) {
            (DEV, Some("2.0.0")) => &self.inspection,
            (DEV, _) => &self.dev,
            _ => &self.adapter,
        }
    }
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires disposable hdm_test"]
async fn cleanup_survives_outage() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (db, p, _) = crate::lab::fixture().await;
    let task = Uuid::new_v4();
    sqlx::query("INSERT INTO hdm.tasks(id,project,principal,idem,spec,priority,status)
 VALUES($1,$2,'jwt:lab','cleanup','{\"algorithm\":\"workface-split\",\"version\":\"1.0.0\"}',0,'CANCELLED')")
 .bind(task).bind(p).execute(&db).await.unwrap();
    let remote = Uuid::new_v4().to_string();
    let mut tx = db.begin().await.unwrap();
    enqueue(&mut tx, task, &remote, true).await.unwrap();
    enqueue(&mut tx, task, &remote, true).await.unwrap();
    tx.commit().await.unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = Router::new()
        .route(
            "/tasks/{id}/cancel",
            post(move |h: HeaderMap| {
                let seen = seen.clone();
                async move {
                    assert_eq!(h["x-consumer-username"], "jwt:lab");
                    if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                        BUSY
                    } else {
                        StatusCode::ACCEPTED
                    }
                }
            }),
        )
        .route(
            "/tasks/{id}",
            axum::routing::delete(|| async { StatusCode::OK }),
        );
    let handle = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
    let a = App {
        db: db.clone(),
        http: reqwest::Client::builder().no_proxy().build().unwrap(),
        adapter: endpoint,
        center: String::new(),
        token: String::new(),
        dev: String::new(),
        inspection: String::new(),
        reg: String::new(),
        bim: String::new(),
    };
    let due = || {
        sqlx::query("UPDATE hdm.task_cleanup SET due=now()-interval '1 day' WHERE task=$1")
            .bind(task)
            .execute(&db)
    };
    assert_eq!(due().await.unwrap().rows_affected(), 1);
    assert_eq!(step(&a).await.unwrap_err(), BUSY);
    assert_eq!(due().await.unwrap().rows_affected(), 1);
    assert!(step(&a).await.unwrap());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(due().await.unwrap().rows_affected(), 0);
    handle.abort();
}
pub(super) async fn enqueue(tx: &mut Tx<'_>, task: Uuid, remote: &str, cancel: bool) -> Res<()> {
    sqlx::query("INSERT INTO hdm.task_cleanup(id,task,remote,cancel) VALUES($1,$2,$3,$4) ON CONFLICT(task,remote) DO NOTHING")
 .bind(Uuid::new_v4()).bind(task).bind(remote).bind(cancel).execute(&mut **tx).await.map_err(db)?;
    Ok(())
}
#[derive(sqlx::FromRow)]
struct Pending {
    id: Uuid,
    remote: String,
    principal: String,
    algorithm: String,
    version: Option<String>,
    cancel: bool,
    attempts: i32,
}
async fn step(a: &App) -> Res<bool> {
    let Some(job)=sqlx::query_as::<_,Pending>("UPDATE hdm.task_cleanup c SET attempts=c.attempts+1,
 due=now()+make_interval(secs=>least(300,10+10*c.attempts)) FROM hdm.tasks t
 WHERE c.id=(SELECT id FROM hdm.task_cleanup WHERE due<=now() ORDER BY due LIMIT 1 FOR UPDATE SKIP LOCKED)
 AND t.id=c.task RETURNING c.id,c.remote,c.cancel,c.attempts,t.principal,t.spec->>'algorithm' AS algorithm,t.spec->>'version' AS version")
 .fetch_optional(&a.db).await.map_err(db)? else{return Ok(false)};
    let base = a.endpoint(&job.algorithm, job.version.as_deref());
    let url = format!("{base}/tasks/{}", job.remote);
    let auth = |r: reqwest::RequestBuilder| {
        r.header("x-consumer-username", &job.principal)
            .header("x-platform-auth", "jwt")
            .timeout(Duration::from_secs(4))
    };
    if job.cancel {
        let r = auth(a.http.post(format!("{url}/cancel")))
            .send()
            .await
            .map_err(|_| BUSY)?;
        // A cancelled dispatch may still be in flight when the first lookup misses it.
        if r.status() == MISS && job.attempts < 5 {
            return Ok(true);
        }
        if !r.status().is_success() && !matches!(r.status(), MISS | CONFLICT | StatusCode::GONE) {
            return Err(BUSY);
        }
    }
    let r = auth(a.http.delete(url)).send().await.map_err(|_| BUSY)?;
    if r.status().is_success() || matches!(r.status(), MISS | StatusCode::GONE) {
        sqlx::query("DELETE FROM hdm.task_cleanup WHERE id=$1")
            .bind(job.id)
            .execute(&a.db)
            .await
            .map_err(db)?;
    }
    Ok(true)
}
pub(super) async fn run(a: App) {
    loop {
        match step(&a).await {
            Ok(true) => continue,
            Err(_) => eprintln!("task cleanup deferred"),
            _ => {}
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
