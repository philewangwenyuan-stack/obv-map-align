use crate::{digest, secret, setting, Failure, MAX};
use axum::body::Bytes;
use reqwest::{redirect::Policy, Certificate, Client};
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};
use std::time::Duration;

const EXPIRY: Duration = Duration::from_secs(90);

pub struct Storage {
    pub bucket: Bucket,
    credentials: Credentials,
    client: Client,
}

impl Storage {
    pub fn new(ca: &[u8]) -> Result<Self, Box<dyn std::error::Error>> {
        let endpoint = format!(
            "https://{}:{}",
            setting("HDM_S3_HOST"),
            setting("HDM_S3_PORT").parse::<u16>()?
        );
        Ok(Self {
            bucket: Bucket::new(
                endpoint.parse()?,
                UrlStyle::Path,
                setting("HDM_BUCKET"),
                setting("HDM_REGION"),
            )?,
            credentials: Credentials::new(setting("HDM_ACCESS_KEY"), secret("s3")),
            client: Client::builder()
                .no_proxy()
                .redirect(Policy::none())
                .https_only(true)
                .tls_built_in_root_certs(false)
                .add_root_certificate(Certificate::from_pem(ca)?)
                .timeout(Duration::from_secs(30))
                .build()?,
        })
    }

    pub async fn put(&self, key: &str, data: Bytes) -> Result<(), Failure> {
        let url = self
            .bucket
            .put_object(Some(&self.credentials), key)
            .sign(EXPIRY);
        let r = self.client.put(url).body(data).send().await?;
        if !r.status().is_success() {
            return Err(Failure::Storage);
        }
        let url = self
            .bucket
            .head_object(Some(&self.credentials), key)
            .sign(EXPIRY);
        let r = self.client.head(url).send().await?;
        if !r.status().is_success() {
            return Err(Failure::Storage);
        }
        Ok(())
    }

    pub async fn get(&self, key: &str, size: i64, hash: &str) -> Result<Bytes, Failure> {
        let url = self
            .bucket
            .get_object(Some(&self.credentials), key)
            .sign(EXPIRY);
        let mut r = self.client.get(url).send().await?;
        if !r.status().is_success()
            || size < 1
            || size > MAX as i64
            || r.content_length() != Some(size as u64)
        {
            return Err(Failure::Storage);
        }
        let mut data = Vec::with_capacity(size as usize);
        while let Some(chunk) = r.chunk().await? {
            if data.len() + chunk.len() > size as usize {
                return Err(Failure::Storage);
            }
            data.extend_from_slice(&chunk);
        }
        if data.len() != size as usize || digest(&data) != hash {
            return Err(Failure::Integrity);
        }
        Ok(data.into())
    }

    // Only report discrepancies. Never treat a listing race as permission to delete.
    pub async fn reconcile(&self, db: &sqlx::PgPool) -> Result<(), Failure> {
        use rusty_s3::actions::ListObjectsV2;
        let mut token: Option<String> = None;
        let mut unexpected = 0;
        let mut missing = 0;
        let mut incomplete = 0;
        loop {
            let mut list = self.bucket.list_objects_v2(Some(&self.credentials));
            list.with_prefix("files/projects/");
            if let Some(t) = token.as_ref() {
                list.with_continuation_token(t.as_str());
            }
            let response = self.client.get(list.sign(EXPIRY)).send().await?;
            if !response.status().is_success() {
                return Err(Failure::Storage);
            }
            let page = ListObjectsV2::parse_response(&response.bytes().await?)
                .map_err(|_| Failure::Storage)?;
            let keys: Vec<String> = page.contents.into_iter().map(|c| c.key).collect();
            let unknown: Vec<String> = sqlx::query_scalar(include_str!("unexpected_objects.sql"))
                .bind(&keys)
                .bind(self.bucket.name())
                .fetch_all(db)
                .await?;
            for k in unknown {
                unexpected += 1;
                println!("{}", serde_json::json!({"unexpected_key":k}));
            }
            if page.next_continuation_token.is_none() {
                break;
            }
            if page.next_continuation_token == token {
                return Err(Failure::Storage);
            }
            token = page.next_continuation_token;
        }
        let mut cursor = (uuid::Uuid::nil(), 0i32);
        loop {
            let rows:Vec<(uuid::Uuid,i32)>=sqlx::query_as("SELECT f.id,p.part_no FROM hdm.project_files f JOIN hdm.file_parts p ON f.id=p.file_id WHERE f.bucket=$1 AND f.state='ready' AND p.confirmed AND (f.id,p.part_no)>($2,$3) ORDER BY f.id,p.part_no LIMIT 256")
          .bind(self.bucket.name()).bind(cursor.0).bind(cursor.1).fetch_all(db).await?;
            if rows.is_empty() {
                break;
            }
            for (id, n) in rows {
                cursor = (id, n);
                let key = crate::center::key(id, n);
                let r = self
                    .client
                    .head(
                        self.bucket
                            .head_object(Some(&self.credentials), &key)
                            .sign(EXPIRY),
                    )
                    .send()
                    .await?;
                if r.status().as_u16() == 404 {
                    missing += 1;
                    println!("{}", serde_json::json!({"missing_key":key}));
                } else if !r.status().is_success() {
                    return Err(Failure::Storage);
                }
            }
        }
        let rows:Vec<uuid::Uuid>=sqlx::query_scalar("SELECT f.id FROM hdm.project_files f WHERE bucket=$1 AND state='ready' AND (SELECT count(*) FROM hdm.file_parts p WHERE p.file_id=f.id AND p.confirmed)<>(size_bytes+$2-1)/$2").bind(self.bucket.name()).bind(MAX as i64).fetch_all(db).await?;
        for id in rows {
            incomplete += 1;
            println!("{}", serde_json::json!({"incomplete_file":id}));
        }
        println!("unexpected={unexpected} missing={missing} incomplete={incomplete}");
        if unexpected + missing + incomplete > 0 {
            return Err(Failure::Integrity);
        }
        Ok(())
    }

    pub async fn delete(&self, key: &str) -> Result<(), Failure> {
        let url = self
            .bucket
            .delete_object(Some(&self.credentials), key)
            .sign(EXPIRY);
        let r = self.client.delete(url).send().await?;
        if !r.status().is_success() {
            return Err(Failure::Storage);
        }
        Ok(())
    }
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires disposable hdm_test"]
async fn reconcile_inventory() {
    let (db, _, f) = crate::lab::fixture().await;
    sqlx::query("INSERT INTO hdm.file_parts(file_id,part_no,sha256,confirmed) VALUES($1,1,repeat('a',64),true)").bind(f).execute(&db).await.unwrap();
    let keys = vec![
        crate::center::key(f, 1),
        crate::center::key(f, 2),
        "files/projects/not-a-uuid/1".to_owned(),
    ];
    let unknown: Vec<String> = sqlx::query_scalar(include_str!("unexpected_objects.sql"))
        .bind(&keys)
        .bind("lab")
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(unknown.len(), 2);
    assert!(!unknown.contains(&keys[0]));
}
