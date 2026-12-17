use super::*;
use axum::{
    body::{to_bytes, Bytes},
    extract::{FromRequest, Multipart},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::multipart::{Form, Part};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Submission {
    algorithm: String,
    version: Option<String>,
    #[serde(default)]
    inputs: BTreeMap<String, Value>,
    #[serde(default)]
    parameters: serde_json::Map<String, Value>,
}

// Preserve bounded input bytes for explicit retries only. The upstream
// credential for remote BIM requests is never stored in the task record.
pub struct Payload {
    pub code: String,
    pub version: Option<String>,
    files: BTreeMap<String, Bytes>,
    parameters: Value,
    remote: Option<Value>,
}
fn bad() -> Error {
    Error(400, 1001, "invalid task input")
}
fn text(v: &Value) -> Result<&str, Error> {
    v.as_str().ok_or_else(bad)
}
fn too_large() -> Error {
    Error(413, 1002, "request exceeds 32 MiB")
}
pub async fn read(req: Request) -> Result<Payload, Error> {
    let content = req
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let mut files = BTreeMap::new();
    let mut job: Submission = if content.starts_with("application/json") {
        let body = to_bytes(req.into_body(), 32 << 20)
            .await
            .map_err(|_| too_large())?;
        serde_json::from_slice(&body).map_err(|_| bad())?
    } else if content.starts_with("multipart/form-data") {
        let mut fields = Multipart::from_request(req, &()).await.map_err(|_| bad())?;
        let mut meta = None;
        while let Some(field) = fields.next_field().await.map_err(|e| {
            if e.status().as_u16() == 413 {
                too_large()
            } else {
                bad()
            }
        })? {
            let key = field.name().ok_or_else(bad)?.to_owned();
            let data = field.bytes().await.map_err(|e| {
                if e.status().as_u16() == 413 {
                    too_large()
                } else {
                    bad()
                }
            })?;
            if key == "task" {
                if meta.is_some() || data.len() > 512 * 1024 {
                    return Err(bad());
                }
                meta = Some(serde_json::from_slice::<Submission>(&data).map_err(|_| bad())?);
            } else if files.len() >= 5 || files.insert(key, data).is_some() {
                return Err(bad());
            }
        }
        meta.ok_or_else(bad)?
    } else {
        return Err(Error(
            415,
            1003,
            "use application/json or multipart/form-data",
        ));
    };
    if job.version.as_ref().is_some_and(|v| v.len() > 64) || job.inputs.len() > 4 {
        return Err(bad());
    }
    if matches!(
        job.algorithm.as_str(),
        "workface-split" | "workorder-dispatch"
    ) {
        let request = job.inputs.remove("request").ok_or_else(bad)?;
        if !files.is_empty()
            || !job.inputs.is_empty()
            || !job.parameters.is_empty()
            || !(if job.algorithm == "workface-split" && job.version.as_deref() == Some("2.0.0") {
                planning::valid_v2(&request)
            } else {
                planning::valid(&job.algorithm, &request)
            })
        {
            return Err(bad());
        }
        if request.to_string().len() > 4 << 20 {
            return Err(Error(413, 1002, "planning request exceeds 4 MiB"));
        }
        return Ok(Payload {
            code: job.algorithm,
            version: job.version,
            parameters: request,
            files,
            remote: None,
        });
    }
    let mut remote = None;
    if job.algorithm == "obv-pcd" && job.inputs.contains_key("access_token") {
        if !files.is_empty()
            || job.inputs.len() != 2
            || job.inputs.contains_key("viewing") == job.inputs.contains_key("manifest_urn")
        {
            return Err(bad());
        }
        text(&job.inputs["access_token"])?;
        remote = Some(json!(job.inputs));
    } else {
        for (key, v) in job.inputs {
            let b = STANDARD
                .decode(text(&v)?)
                .map_err(|_| Error(400, 1001, "inline inputs must be Base64"))?;
            if files.insert(key, b.into()).is_some() {
                return Err(bad());
            }
        }
    }
    let keys: &[&str] = match job.algorithm.as_str() {
        "point-cloud-registration" => &["reference_pcd", "moving_pcd"],
        "map-align" => &[
            "reference_pgm",
            "reference_yaml",
            "moving_pgm",
            "moving_yaml",
        ],
        "obv-pcd" if remote.is_some() => &[],
        "obv-pcd" => &["model"],
        _ => return Err(unknown()),
    };
    if files.len() != keys.len()
        || keys
            .iter()
            .any(|k| files.get(*k).is_none_or(|b| b.is_empty()))
    {
        return Err(Error(
            400,
            1001,
            "missing, empty or unexpected algorithm files",
        ));
    }
    let allowed: &[&str] = match job.algorithm.as_str() {
        "map-align" => &[
            "reference_grid_pose_in_obv",
            "reference_slam_origin_in_obv",
            "moving_grid_pose_in_obv",
            "moving_slam_origin_in_obv",
            "mode",
            "config_yaml",
        ],
        "obv-pcd" => &["resolution_m"],
        _ => &[
            "mode",
            "inlier_distance_m",
            "voxel_size_m",
            "structure_weights",
            "output",
            "pose_only",
            "gravity_aligned",
            "partial_overlap",
            "coarse_method",
            "fine_method",
        ],
    };
    if job
        .parameters
        .keys()
        .any(|k| !allowed.contains(&k.as_str()))
    {
        return Err(Error(400, 1001, "unsupported algorithm parameter"));
    }
    if job.algorithm == "map-align" {
        if job.parameters.contains_key("reference_grid_pose_in_obv")
            == job.parameters.contains_key("reference_slam_origin_in_obv")
        {
            return Err(Error(400, 1001, "supply exactly one reference pose"));
        }
        if let Some(mode) = job.parameters.remove("mode") {
            let mode = text(&mode)?;
            if job.parameters.contains_key("config_yaml")
                || !matches!(
                    mode,
                    "auto" | "partial_overlap" | "equal_walls" | "interior_weighted" | "landmarks"
                )
            {
                return Err(bad());
            }
            job.parameters
                .insert("config_yaml".into(), json!(format!("mode: {mode}\n")));
        }
        if job
            .parameters
            .get("config_yaml")
            .is_some_and(|v| !v.is_string())
        {
            return Err(bad());
        }
    }
    if job
        .parameters
        .get("resolution_m")
        .is_some_and(|v| !v.as_f64().is_some_and(|v| (0.005..=1.).contains(&v)))
    {
        return Err(bad());
    }
    if json!(job.parameters).to_string().len() > 300 * 1024 {
        return Err(bad());
    }
    Ok(Payload {
        code: job.algorithm,
        version: job.version,
        parameters: Value::Object(job.parameters),
        files,
        remote,
    })
}
impl Payload {
    pub fn retryable(&self) -> bool {
        self.remote.is_none()
    }
    pub fn size(&self) -> usize {
        self.files.values().map(|b| b.len()).sum::<usize>() + self.parameters.to_string().len()
    }
    pub fn build(&self, app: &App, base: &str) -> reqwest::RequestBuilder {
        let client = &app.client;
        if matches!(self.code.as_str(), "workface-split" | "workorder-dispatch") {
            if self.code == "workface-split" && self.version.as_deref() == Some("2.0.0") {
                return client
                    .post(format!("{base}/v2/split"))
                    .json(&self.parameters);
            }
            let op = if self.code == "workface-split" {
                "split"
            } else {
                "dispatch"
            };
            return client
                .post(format!("{base}/v1/{op}"))
                .json(&self.parameters);
        }
        if let Some(mut data) = self.remote.clone() {
            if !self.parameters["resolution_m"].is_null() {
                data["resolution_m"] = self.parameters["resolution_m"].clone()
            }
            return client.post(format!("{base}/v1/convert")).json(&data);
        }
        let mut form = Form::new();
        for (key, b) in &self.files {
            let field = if key == "model" { "file" } else { key };
            let filename = key.replace('_', ".");
            form = form.part(
                field.to_owned(),
                Part::stream_with_length(b.clone(), b.len() as u64).file_name(filename),
            );
        }
        let mut options = self.parameters.clone();
        let endpoint = match self.code.as_str() {
            "map-align" => {
                if let Some(config) = options.as_object_mut().unwrap().remove("config_yaml") {
                    form = form.text("config_yaml", config.as_str().unwrap().to_owned())
                }
                form = form.text("options", options.to_string());
                "/v2/align"
            }
            "obv-pcd" => {
                if let Some(res) = options.get("resolution_m") {
                    form = form.text("resolution_m", res.to_string())
                }
                "/v1/convert"
            }
            _ => {
                form = form.text("options", options.to_string());
                "/v1/align"
            }
        };
        client.post(format!("{base}{endpoint}")).multipart(form)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    async fn parse(data: Value) -> Result<Payload, Error> {
        read(
            Request::builder()
                .header("Content-Type", "application/json")
                .body(axum::body::Body::from(data.to_string()))
                .unwrap(),
        )
        .await
    }
    #[tokio::test]
    async fn remote_credentials_disable_retry() {
        let p = parse(
            json!({"algorithm":"obv-pcd","inputs":{"access_token":"test","manifest_urn":"test"}}),
        )
        .await
        .unwrap();
        assert!(!p.retryable());
        assert!(
            parse(json!({"algorithm":"obv-pcd","inputs":{"model":"AQ=="}}))
                .await
                .unwrap()
                .retryable()
        );
    }
    #[tokio::test]
    async fn reject_unknown_fields_and_missing_files() {
        assert!(
            parse(json!({"algorithm":"obv-pcd","inputs":{"model":"AQ=="},"target":"test"}))
                .await
                .is_err()
        );
        assert!(parse(
            json!({"algorithm":"point-cloud-registration","inputs":{"moving_pcd":"AQ=="}})
        )
        .await
        .is_err());
    }
}
