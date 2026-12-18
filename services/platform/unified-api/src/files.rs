//! Server-to-server file client. Owner comes from trusted platform identity.
use reqwest::{Client, Method, StatusCode};
use std::{error::Error, time::Duration};
use uuid::Uuid;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct Files {
    client: Client,
    base: String,
    token: String,
}

impl Files {
    pub fn configured() -> Result<Self> {
        let token = std::fs::read_to_string("/run/secrets/hdm-token")?;
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(105))
            .build()?;
        Ok(Self {
            client,
            base: format!("{}/v1/files", std::env::var("HDM_FILES_URL")?),
            token: token.trim().to_owned(),
        })
    }

    fn request(&self, method: Method, owner: &str, id: Option<Uuid>) -> reqwest::RequestBuilder {
        let url = match id {
            Some(id) => format!("{}/{id}", self.base),
            None => self.base.clone(),
        };
        self.client
            .request(method, url)
            .bearer_auth(&self.token)
            .header("x-hdm-owner", owner)
    }

    pub async fn put(&self, owner: &str, data: Vec<u8>) -> Result<Uuid> {
        let r = self.request(Method::POST, owner, None).body(data).send().await?;
        if r.status() != StatusCode::CREATED {
            return Err(format!("upload failed: {}", r.status()).into());
        }
        let file = r.json::<serde_json::Value>().await?;
        Ok(file["id"].as_str().ok_or("missing file ID")?.parse()?)
    }

    pub async fn get(&self, owner: &str, id: Uuid) -> Result<Vec<u8>> {
        let r = self.request(Method::GET, owner, Some(id)).send().await?;
        if r.status() != StatusCode::OK {
            return Err(format!("download failed: {}", r.status()).into());
        }
        Ok(r.bytes().await?.to_vec())
    }

    pub async fn delete(&self, owner: &str, id: Uuid) -> Result<()> {
        let r = self.request(Method::DELETE, owner, Some(id)).send().await?;
        if r.status() != StatusCode::NO_CONTENT {
            return Err(format!("delete failed: {}", r.status()).into());
        }
        Ok(())
    }
}

pub async fn verify() -> Result<()> {
    let files = Files::configured()?;
    let owner = format!("check-{}", Uuid::new_v4());
    let payload = format!("HDM synthetic artifact {}", Uuid::new_v4()).into_bytes();
    let id = files.put(&owner, payload.clone()).await?;
    let read = files.get(&owner, id).await;
    files.delete(&owner, id).await?;
    if read? != payload {
        return Err("artifact mismatch".into());
    }
    println!("PASS platform-api -> hdm-files: upload, download, compare, delete");
    Ok(())
}
