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
