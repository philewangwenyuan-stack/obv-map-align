use super::*;

const REFERENCED: Problem = Problem(
    StatusCode::CONFLICT,
    "file is referenced or changed; see file status",
);

#[derive(sqlx::FromRow, Serialize, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
struct Refs {
    active: i64,
    inputs: i64,
    outputs: i64,
    versions: i64,
}
async fn refs(tx: &mut Tx<'_>, id: Uuid) -> Result<Refs, Problem> {
    // Caller already holds a row lock. A separate statement sees all references
    // committed while waiting for the lock under PostgreSQL READ COMMITTED.
    Ok(sqlx::query_as(
        "SELECT count(*) FILTER(WHERE t.status IN ('QUEUED','RUNNING')) AS active,
 count(*) AS inputs,(SELECT count(*) FROM hdm.task_outputs WHERE file_id=$1) AS outputs,
 (SELECT count(*) FROM hdm.dataset_versions WHERE file_id=$1) AS versions
 FROM hdm.task_inputs i JOIN hdm.tasks t ON t.id=i.task WHERE i.file_id=$1",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await?)
}
pub(super) async fn describe(tx: &mut Tx<'_>, f: &File, meta: &mut Value) -> Result<(), Problem> {
    meta["references"] = json!(refs(tx, f.id).await?);
    meta["purge_at"] = json!(
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT purge_at::text FROM hdm.project_files WHERE id=$1"
        )
        .bind(f.id)
        .fetch_one(&mut **tx)
        .await?
    );
    Ok(())
}
async fn audit(tx: &mut Tx<'_>, id: Uuid, who: &str, event: &str) -> Result<(), Problem> {
    sqlx::query(
        "INSERT INTO hdm.file_events(id,project,file_id,principal,event)
 SELECT $1,project,id,$3,$4 FROM hdm.project_files WHERE id=$2",
    )
    .bind(Uuid::new_v4())
    .bind(id)
    .bind(who)
    .bind(event)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
fn days(name: &str, default: i32) -> i32 {
    std::env::var(name)
        .map(|x| {
            x.parse::<i32>()
                .ok()
                .filter(|n| (1..=3650).contains(n))
                .expect("invalid lifecycle days")
        })
        .unwrap_or(default)
}
async fn trash(tx: &mut Tx<'_>, id: Uuid, who: &str, event: &str) -> Result<(), Problem> {
    sqlx::query(
        "UPDATE hdm.project_files SET previous_state=state,state='trashed',
 purge_at=now()+make_interval(days=>$2) WHERE id=$1",
    )
    .bind(id)
    .bind(days("HDM_TRASH_DAYS", 30))
    .execute(&mut **tx)
    .await?;
    audit(tx, id, who, event).await
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Confirm {
    sha256: String,
    references: Refs,
}

enum Action {
    Remove,
    Restore,
    Retire(Confirm),
    Purge(Confirm),
}
async fn change(pool: &PgPool, bucket: &str, user: &str, id: Uuid, action: Action) -> Reply {
    let mut tx = pool.begin().await?;
    let f = lookup(&mut tx, bucket, id, user, true).await?;
    if !f.can_write(user) {
        return Err(DENIED);
    }
    let counts = refs(&mut tx, id).await?;
    if let Action::Retire(ref c) | Action::Purge(ref c) = action {
        if f.role != "owner" {
            return Err(DENIED);
        }
        if c.sha256 != f.sha256 || c.references != counts {
            return Err(REFERENCED);
        }
    }
    if counts.active > 0 {
        return Err(REFERENCED);
    }
    let state = match action {
        Action::Restore if f.state == "trashed" => {
            let v:String=sqlx::query_scalar("UPDATE hdm.project_files SET state=previous_state,previous_state=NULL,purge_at=NULL,activity_at=now() WHERE id=$1 RETURNING state").bind(id).fetch_one(&mut *tx).await?;
            audit(&mut tx, id, user, "RESTORE").await?;
            v
        }
        Action::Remove if matches!(f.state.as_str(), "trashed" | "deleting") => f.state,
        Action::Remove | Action::Retire(_) if f.state == "ready" => {
            let linked = counts.inputs + counts.outputs + counts.versions > 0;
            if linked && matches!(action, Action::Remove) {
                return Err(REFERENCED);
            }
            trash(
                &mut tx,
                id,
                user,
                if linked { "RETIRE_REFERENCED" } else { "TRASH" },
            )
            .await?;
            "trashed".to_owned()
        }
        Action::Remove | Action::Purge(_)
            if (matches!(action, Action::Purge(_)) && f.state == "trashed")
                || (matches!(action, Action::Remove)
                    && matches!(f.state.as_str(), "uploading" | "failed" | "verifying")) =>
        {
            sqlx::query("UPDATE hdm.project_files SET state='deleting',retry_at=now(),purge_at=NULL WHERE id=$1").bind(id).execute(&mut *tx).await?;
            audit(
                &mut tx,
                id,
                user,
                if f.state == "trashed" {
                    "PURGE"
                } else {
                    "ABORT_UPLOAD"
                },
            )
            .await?;
            "deleting".to_owned()
        }
        _ => return Err(CONFLICT),
    };
    tx.commit().await?;
    Ok(Json(json!({"state":state})))
}
pub(super) async fn remove(State(s): State<Shared>, h: HeaderMap, Path(id): Path<Uuid>) -> Reply {
    change(&s.db, s.store.bucket.name(), actor(&h), id, Action::Remove).await
}
pub(super) async fn restore(State(s): State<Shared>, h: HeaderMap, Path(id): Path<Uuid>) -> Reply {
    change(&s.db, s.store.bucket.name(), actor(&h), id, Action::Restore).await
}
pub(super) async fn retire(
    State(s): State<Shared>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Json(c): Json<Confirm>,
) -> Reply {
    change(
        &s.db,
        s.store.bucket.name(),
        actor(&h),
        id,
        Action::Retire(c),
    )
    .await
}
pub(super) async fn purge(
    State(s): State<Shared>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Json(c): Json<Confirm>,
) -> Reply {
    change(
        &s.db,
        s.store.bucket.name(),
        actor(&h),
        id,
        Action::Purge(c),
    )
    .await
}

async fn expire(pool: &PgPool, bucket: &str, idle: i32) -> Result<(), Problem> {
    let mut tx = pool.begin().await?;
    let candidates:Vec<(Uuid,String)>=sqlx::query_as("SELECT id,state FROM hdm.project_files f WHERE bucket=$1 AND
 ((state='trashed' AND purge_at<=now()) OR (state IN ('uploading','failed') AND activity_at<now()-make_interval(days=>$2)
 AND NOT EXISTS(SELECT FROM hdm.file_parts p WHERE p.file_id=f.id AND p.changed_at>=now()-make_interval(days=>$2))))
 ORDER BY purge_at NULLS LAST,activity_at LIMIT 32 FOR UPDATE SKIP LOCKED").bind(bucket).bind(idle).fetch_all(&mut *tx).await?;
    for (id, state) in candidates {
        if state == "trashed" {
            sqlx::query("UPDATE hdm.project_files SET state='deleting',retry_at=now() WHERE id=$1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            audit(&mut tx, id, "system", "EXPIRE").await?;
        } else {
            // A part may have completed since the candidate query started.
            let recent:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM hdm.file_parts WHERE file_id=$1 AND changed_at>=now()-make_interval(days=>$2))").bind(id).bind(idle).fetch_one(&mut *tx).await?;
            if !recent {
                trash(&mut tx, id, "system", "STALE_UPLOAD").await?
            }
        }
    }
    tx.commit().await?;
    Ok(())
}
pub(super) fn start(s: Shared) {
    let idle = days("HDM_UPLOAD_IDLE_DAYS", 14);
    days("HDM_TRASH_DAYS", 30);
    tokio::spawn(async move {
        loop {
            if let Err(e) = expire(&s.db, s.store.bucket.name(), idle).await {
                eprintln!("lifecycle sweep: {e:?}")
            }
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    });
}
#[tokio::test]
#[ignore = "requires disposable hdm_test"]
async fn recycle_and_protect() {
    let (pool, p, f) = crate::lab::fixture().await;
    let act = |a| change(&pool, "lab", "jwt:lab", f, a);
    assert_eq!(
        change(&pool, "lab", "jwt:guest", f, Action::Remove)
            .await
            .unwrap_err()
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(act(Action::Remove).await.unwrap().0["state"], "trashed");
    assert_eq!(act(Action::Restore).await.unwrap().0["state"], "ready");
    let d = Uuid::new_v4();
    sqlx::query("INSERT INTO hdm.datasets VALUES($1,$2,'x','map','x','m',now())")
        .bind(d)
        .bind(p)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO hdm.dataset_versions VALUES(gen_random_uuid(),$1,1,$2,repeat('a',64),'jwt:lab',now())").bind(d).bind(f).execute(&pool).await.unwrap();
    assert_eq!(
        act(Action::Remove).await.unwrap_err().0,
        StatusCode::CONFLICT
    );
    let confirm = |n| Confirm {
        sha256: "a".repeat(64),
        references: Refs {
            active: 0,
            inputs: 0,
            outputs: 0,
            versions: n,
        },
    };
    assert!(act(Action::Retire(confirm(0))).await.is_err());
    assert_eq!(
        act(Action::Retire(confirm(1))).await.unwrap().0["state"],
        "trashed"
    );
    assert_eq!(
        act(Action::Purge(confirm(1))).await.unwrap().0["state"],
        "deleting"
    );
    let stale = crate::lab::file(&pool, p, "uploading").await;
    sqlx::query("UPDATE hdm.project_files SET activity_at=now()-interval '20 days' WHERE id=$1")
        .bind(stale)
        .execute(&pool)
        .await
        .unwrap();
    let recent = crate::lab::file(&pool, p, "uploading").await;
    sqlx::query("UPDATE hdm.project_files SET activity_at=now()-interval '20 days' WHERE id=$1")
        .bind(recent)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO hdm.file_parts(file_id,part_no,sha256) VALUES($1,1,repeat('a',64))")
        .bind(recent)
        .execute(&pool)
        .await
        .unwrap();
    expire(&pool, "lab", 14).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT state FROM hdm.project_files WHERE id=$1")
            .bind(recent)
            .fetch_one(&pool)
            .await
            .unwrap(),
        "uploading"
    );
    let expired = crate::lab::file(&pool, p, "ready").await;
    let _ = change(&pool, "lab", "jwt:lab", expired, Action::Remove)
        .await
        .unwrap();
    sqlx::query("UPDATE hdm.project_files SET purge_at=now()-interval '1 day' WHERE id=$1")
        .bind(expired)
        .execute(&pool)
        .await
        .unwrap();
    expire(&pool, "lab", 14).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT state FROM hdm.project_files WHERE id=$1")
            .bind(expired)
            .fetch_one(&pool)
            .await
            .unwrap(),
        "deleting"
    );
    assert_eq!(
        change(&pool, "lab", "jwt:lab", stale, Action::Restore)
            .await
            .unwrap()
            .0["state"],
        "uploading"
    );
}
