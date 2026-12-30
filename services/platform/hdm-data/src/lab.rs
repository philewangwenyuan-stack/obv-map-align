//! Run only in the isolated PostgreSQL fixture, never using service credentials.
use super::*;
pub async fn fixture() -> (PgPool, Uuid, Uuid) {
    assert_eq!(std::env::var("HDM_ISOLATED_TEST").as_deref(), Ok("1"));
    let opts = PgConnectOptions::new()
        .host("localhost")
        .database("hdm_test")
        .ssl_mode(PgSslMode::Disable);
    let admin = PgPoolOptions::new()
        .connect_with(opts.clone().username("postgres"))
        .await
        .unwrap();
    for _ in 0..2 {
        sqlx::migrate!().run(&admin).await.unwrap();
    }
    let db = PgPoolOptions::new()
        .connect_with(opts.username("hdm_files"))
        .await
        .unwrap();
    let p = Uuid::new_v4();
    sqlx::query("INSERT INTO hdm.projects(id,name,creator) VALUES($1,'lab','jwt:lab')")
        .bind(p)
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO hdm.members VALUES($1,'jwt:lab','owner'),($1,'jwt:guest','viewer')")
        .bind(p)
        .execute(&db)
        .await
        .unwrap();
    let f = file(&db, p, "ready").await;
    (db, p, f)
}
pub async fn file(db: &PgPool, p: Uuid, state: &str) -> Uuid {
    let f = Uuid::new_v4();
    sqlx::query("INSERT INTO hdm.project_files(id,project,uploader,name,bucket,size_bytes,sha256,state) VALUES($1,$2,'jwt:lab','sample','lab',1,repeat('a',64),$3)").bind(f).bind(p).bind(state).execute(db).await.unwrap();
    f
}
