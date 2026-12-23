//! Batch inference for Vertex AI (`publisher: google`): requests are uploaded to GCS as a JSONL
//! file in the `generateContent` format, a `BatchPredictionJob` runs them, and the predictions
//! JSONL files are read back from the output directory in GCS.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::media::image_mime;
use super::{ERRORS, Gemini};
use crate::models::batch::{batch_ended, may_create, patiently, refused_unless_over, submitted};
use crate::models::http;
use crate::models::{
    BatchEvent, BatchEvents, BatchOutcome, BatchRequest, BatchResult, BatchReturn, MediaInput, ModelError,
    ModelInvocation, ModelResponse, Reasoning, ResponseInfo, Role, StopReason, Usage,
};

pub(super) const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(30);
const GCS_BASE_URL: &str = "https://storage.googleapis.com";
const GCS_HOST: &str = "storage.googleapis.com";

#[derive(Debug, Clone)]
pub(super) struct VertexBatchConfig {
    /// `https://{host}/v1/projects/{project}/locations/{location}/batchPredictionJobs`
    pub(super) batch_url: String,
    /// `https://storage.googleapis.com` (overridden in tests).
    pub(super) gcs_base_url: String,
    pub(super) input_uri: String,
    pub(super) output_uri_prefix: String,
}

impl VertexBatchConfig {
    pub(super) fn new(host: &str, project: &str, location: &str, input_uri: String, output_uri_prefix: String) -> Self {
        Self {
            batch_url: format!("https://{host}/v1/projects/{project}/locations/{location}/batchPredictionJobs"),
            gcs_base_url: GCS_BASE_URL.to_string(),
            input_uri,
            output_uri_prefix,
        }
    }
}

/// Splits `gs://bucket/prefix` into `(bucket, normalized_prefix)` where a non-empty prefix ends
/// with `/`. Returns `None` if `uri` is not a `gs://` URI or has an empty bucket.
pub(crate) fn split_gcs(uri: &str) -> Option<(String, String)> {
    let rest = uri.strip_prefix("gs://")?;
    let (bucket, raw_prefix) = match rest.split_once('/') {
        Some((b, p)) => (b, p),
        None => (rest, ""),
    };
    if bucket.is_empty() || bucket.chars().any(char::is_whitespace) {
        return None;
    }
    let trimmed = raw_prefix.trim_matches('/');
    let prefix = if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}/")
    };
    Some((bucket.to_string(), prefix))
}

/// Validates a `gs://` URI and returns the GCS REST API host for `allowed_hosts` checking.
pub(crate) fn gcs_host(uri: &str) -> Result<String, String> {
    split_gcs(uri).ok_or_else(|| format!("`{uri}` is not a gs:// URI"))?;
    Ok(GCS_HOST.to_string())
}

fn encode_segment(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

impl Gemini {
    pub(super) async fn run_batch(&self, requests: Vec<BatchRequest>, events: BatchEvents) -> BatchReturn {
        // Vertex AI Batch Prediction infers a single tabular schema per input JSONL file.
        // Mixing rows with `generationConfig.responseJsonSchema` and rows without it causes
        // Vertex AI to pad the plain rows with `"responseJsonSchema": null`, which the
        // GenerateContentRequest proto validator rejects. Split mixed batches into two
        // homogeneous jobs so each JSONL file has a uniform schema.
        let has_schema = requests.iter().any(|r| r.invocation.schema.is_some());
        let has_plain = requests.iter().any(|r| r.invocation.schema.is_none());
        if has_schema && has_plain {
            let (with_schema, plain): (Vec<_>, Vec<_>) =
                requests.into_iter().partition(|r| r.invocation.schema.is_some());
            let mut out = self.run_batch_job(plain, events.clone()).await?;
            out.extend(self.run_batch_job(with_schema, events).await?);
            return Ok(out);
        }
        self.run_batch_job(requests, events).await
    }

    async fn run_batch_job(&self, requests: Vec<BatchRequest>, events: BatchEvents) -> BatchReturn {
        let Some(cfg) = &self.batch else {
            let msg = if self.who.provider == "vertex_ai" {
                "this model has no `batch` block in the yml"
            } else {
                "batch is not available in the Gemini Interactions API yet"
            };
            return Err(self.who.unsupported(vec![msg.into()]));
        };

        let bad_uri = |what: &str, uri: &str| self.who.unsupported(vec![format!("{what} `{uri}` is not a gs:// URI")]);
        let (in_bucket, in_prefix) = split_gcs(&cfg.input_uri).ok_or_else(|| bad_uri("input_uri", &cfg.input_uri))?;
        let (_, _) =
            split_gcs(&cfg.output_uri_prefix).ok_or_else(|| bad_uri("output_uri_prefix", &cfg.output_uri_prefix))?;

        let mut results: Vec<BatchResult> = Vec::new();
        let mut sent: Vec<(String, String, Value)> = Vec::new(); // (record key, request id, request body)
        let mut lines = Vec::new();
        for r in requests {
            match self.batch_record(&r.invocation) {
                Ok(request_body) => {
                    let record_key = format!("REC{:08}", sent.len());
                    lines.push(json!({ "key": record_key, "request": request_body }).to_string());
                    sent.push((record_key, r.id, request_body));
                }
                // a request that cannot go in a batch does not stop the others
                Err(e) => results.push(BatchResult {
                    id: r.id,
                    result: Err(e),
                }),
            }
        }
        if lines.is_empty() {
            return Ok(results);
        }

        let name = format!("a-graph-{}", uuid::Uuid::new_v4().simple());
        let input_key = format!("{in_prefix}{name}.jsonl");
        let upload_url = format!(
            "{}/upload/storage/v1/b/{}/o?uploadType=media&name={}",
            cfg.gcs_base_url.trim_end_matches('/'),
            encode_segment(&in_bucket),
            encode_segment(&input_key)
        );
        let body = lines.join("\n") + "\n";
        let req = self
            .client
            .post(&upload_url)
            .headers(self.headers().await?)
            .header(reqwest::header::CONTENT_TYPE, "application/x-ndjson")
            .body(body);
        http::send(&self.who, req, &ERRORS).await?;

        if !may_create(&events, sent.len()) {
            return Err(self
                .who
                .provider_error(None, "the run let go of the batch before its job was created"));
        }

        let job_body = json!({
            "displayName": name,
            "model": format!("publishers/google/models/{}", self.model),
            "inputConfig": {
                "instancesFormat": "jsonl",
                "gcsSource": { "uris": [format!("gs://{in_bucket}/{input_key}")] }
            },
            "outputConfig": {
                "predictionsFormat": "jsonl",
                "gcsDestination": { "outputUriPrefix": cfg.output_uri_prefix }
            }
        });
        let create_req = self
            .client
            .post(&cfg.batch_url)
            .headers(self.headers().await?)
            .json(&job_body);
        let created_text = http::send(&self.who, create_req, &ERRORS).await?;
        let created: Value = serde_json::from_str(&created_text)
            .map_err(|e| self.who.invalid(format!("the batch answer is not JSON: {e}")))?;
        let full_name = created
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| self.who.invalid("the batch job answer has no `name`"))?;
        let job_id = full_name.rsplit('/').next().unwrap_or(full_name).to_string();

        if !submitted(&events, &job_id, sent.len(), self.cancel(&job_id)).await {
            return Err(self
                .who
                .provider_error(None, "the run let go of the batch: its job was cancelled"));
        }

        let status_url = format!("{}/{job_id}", cfg.batch_url.trim_end_matches('/'));
        let (state, output_dir, error_message) = loop {
            let job: Value = patiently(self.poll_interval, || async {
                let req = self.client.get(&status_url).headers(self.headers().await?);
                let text = http::send(&self.who, req, &ERRORS).await?;
                serde_json::from_str(&text).map_err(|e| self.who.invalid(format!("the batch status is not JSON: {e}")))
            })
            .await?;
            let state = job
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("JOB_STATE_UNSPECIFIED")
                .to_string();
            let _ = events.send(BatchEvent::Status {
                batch_id: job_id.clone(),
                status: state.clone(),
            });
            if matches!(
                state.as_str(),
                "JOB_STATE_SUCCEEDED"
                    | "JOB_STATE_PARTIALLY_SUCCEEDED"
                    | "JOB_STATE_FAILED"
                    | "JOB_STATE_CANCELLED"
                    | "JOB_STATE_EXPIRED"
            ) {
                let out_dir = job
                    .pointer("/outputInfo/gcsOutputDirectory")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let err_msg = job
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                break (state, out_dir, err_msg);
            }
            tokio::time::sleep(self.poll_interval).await;
        };

        let outcome = match state.as_str() {
            "JOB_STATE_SUCCEEDED" | "JOB_STATE_PARTIALLY_SUCCEEDED" => BatchOutcome::Completed,
            "JOB_STATE_EXPIRED" => BatchOutcome::Expired,
            _ => BatchOutcome::Failed,
        };
        let _ = events.send(BatchEvent::Finished {
            batch_id: job_id.clone(),
            outcome,
        });

        let Some(dir_uri) = output_dir else {
            return Err(self.who.provider_said(None, None, batch_ended(&state), error_message));
        };
        let Some((out_bucket, out_dir_prefix)) = split_gcs(&dir_uri) else {
            return Err(self.who.invalid(format!(
                "`outputInfo.gcsOutputDirectory` `{dir_uri}` is not a gs:// URI"
            )));
        };

        let object_names = self.list_jsonl_objects(cfg, &out_bucket, &out_dir_prefix).await?;
        if object_names.is_empty() {
            return Err(self.who.provider_said(None, None, batch_ended(&state), error_message));
        }

        let mut by_key: HashMap<String, Value> = HashMap::new();
        let mut without_key: Vec<Value> = Vec::new();
        for obj_name in object_names {
            let text = self.download_gcs_object(cfg, &out_bucket, &obj_name).await?;
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                let v: Value = serde_json::from_str(line)
                    .map_err(|e| self.who.invalid(format!("a result line is not JSON: {e}")))?;
                if let Some(k) = v.get("key").and_then(Value::as_str) {
                    by_key.insert(k.to_string(), v);
                } else {
                    without_key.push(v);
                }
            }
        }

        for (record_key, id, request_body) in sent {
            let matched = by_key.remove(&record_key).or_else(|| {
                without_key
                    .iter()
                    .position(|line| line.get("request") == Some(&request_body))
                    .map(|idx| without_key.remove(idx))
            });
            let result = match matched {
                None => Err(self.who.invalid(format!("the batch has no result for request `{id}`"))),
                Some(line) => self.parse_batch_line(&line),
            };
            results.push(BatchResult { id, result });
        }
        Ok(results)
    }

    pub(super) async fn cancel(&self, job_id: &str) -> Result<(), ModelError> {
        let Some(cfg) = &self.batch else {
            return Ok(());
        };
        let base = cfg.batch_url.trim_end_matches('/');
        let cancel_url = format!("{base}/{job_id}:cancel");
        let req = self.client.post(&cancel_url).headers(self.headers().await?);
        let Err(refused) = http::send(&self.who, req, &ERRORS).await else {
            return Ok(());
        };
        let status_url = format!("{base}/{job_id}");
        let state = match self.headers().await {
            Ok(h) => match http::send(&self.who, self.client.get(&status_url).headers(h), &ERRORS).await {
                Ok(text) => serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v.get("state").and_then(Value::as_str).map(str::to_string)),
                Err(_) => None,
            },
            Err(_) => None,
        };
        refused_unless_over(
            refused,
            state.as_deref(),
            &[
                "JOB_STATE_SUCCEEDED",
                "JOB_STATE_PARTIALLY_SUCCEEDED",
                "JOB_STATE_FAILED",
                "JOB_STATE_CANCELLED",
                "JOB_STATE_CANCELLING",
                "JOB_STATE_EXPIRED",
            ],
        )
    }

    async fn list_jsonl_objects(
        &self,
        cfg: &VertexBatchConfig,
        bucket: &str,
        prefix: &str,
    ) -> Result<Vec<String>, ModelError> {
        let mut out = Vec::new();
        let mut page_token: Option<String> = None;
        loop {
            let mut url = format!(
                "{}/storage/v1/b/{}/o?prefix={}",
                cfg.gcs_base_url.trim_end_matches('/'),
                encode_segment(bucket),
                encode_segment(prefix)
            );
            if let Some(tok) = &page_token {
                url.push_str("&pageToken=");
                url.push_str(&encode_segment(tok));
            }
            let page: Value = patiently(self.poll_interval, || async {
                let req = self.client.get(&url).headers(self.headers().await?);
                let text = http::send(&self.who, req, &ERRORS).await?;
                serde_json::from_str(&text).map_err(|e| self.who.invalid(format!("the GCS listing is not JSON: {e}")))
            })
            .await?;
            if let Some(items) = page.get("items").and_then(Value::as_array) {
                for item in items {
                    if let Some(name) = item.get("name").and_then(Value::as_str)
                        && name.ends_with(".jsonl")
                    {
                        out.push(name.to_string());
                    }
                }
            }
            match page.get("nextPageToken").and_then(Value::as_str) {
                Some(tok) if !tok.is_empty() => page_token = Some(tok.to_string()),
                _ => break,
            }
        }
        Ok(out)
    }

    async fn download_gcs_object(
        &self,
        cfg: &VertexBatchConfig,
        bucket: &str,
        object_name: &str,
    ) -> Result<String, ModelError> {
        let url = format!(
            "{}/storage/v1/b/{}/o/{}?alt=media",
            cfg.gcs_base_url.trim_end_matches('/'),
            encode_segment(bucket),
            encode_segment(object_name)
        );
        patiently(self.poll_interval, || async {
            let req = self.client.get(&url).headers(self.headers().await?);
            http::send(&self.who, req, &ERRORS).await
        })
        .await
    }

    /// Builds one `generateContent` request body for a Vertex AI batch JSONL record.
    fn batch_record(&self, call: &ModelInvocation) -> Result<Value, ModelError> {
        if !call.output_media.is_empty() {
            return Err(self
                .who
                .unsupported(vec!["a produced media cannot go in a batch".into()]));
        }
        if !call.tools.is_empty() || !call.tool_rounds.is_empty() {
            return Err(self.who.unsupported(vec!["tools cannot go in a batch".into()]));
        }
        if call.logprobs.is_some() {
            return Err(self
                .who
                .unsupported(vec!["logprobs are not supported in a Vertex AI Gemini batch".into()]));
        }

        let mut contents = Vec::new();
        for e in &call.history {
            if e.content.is_empty() {
                continue;
            }
            let role = match e.role {
                Role::User => "user",
                Role::Assistant => "model",
            };
            contents.push(json!({ "role": role, "parts": [{ "text": e.content }] }));
        }

        let mut parts = Vec::new();
        for m in &call.media {
            match m {
                MediaInput::Markdown(md) => parts.push(json!({ "text": md })),
                MediaInput::Image { format, data } => {
                    parts.push(json!({ "inlineData": { "mimeType": image_mime(format), "data": data } }))
                }
            }
        }
        if !call.user.is_empty() {
            parts.push(json!({ "text": call.user }));
        }
        contents.push(json!({ "role": "user", "parts": parts }));

        let mut body = Map::new();
        body.insert("contents".into(), Value::Array(contents));
        if !call.system.is_empty() {
            body.insert(
                "systemInstruction".into(),
                json!({ "parts": [{ "text": call.system }] }),
            );
        }

        let mut config = Map::new();
        if let Some(n) = call.max_tokens {
            config.insert("maxOutputTokens".into(), json!(n));
        }
        if let Some(t) = call.temperature {
            config.insert("temperature".into(), json!(t));
        }
        if let Some(p) = call.top_p {
            config.insert("topP".into(), json!(p));
        }
        if let Some(level) = call.reasoning {
            let level = match level {
                Reasoning::Off => {
                    return Err(self.who.unsupported(vec![
                        "Gemini cannot switch thinking off: its levels are minimal, low, medium, high".into(),
                    ]));
                }
                Reasoning::Minimal => "MINIMAL",
                Reasoning::Low => "LOW",
                Reasoning::Medium => "MEDIUM",
                Reasoning::High | Reasoning::Max => "HIGH",
            };
            config.insert(
                "thinkingConfig".into(),
                json!({ "thinkingLevel": level, "includeThoughts": true }),
            );
        }
        if let Some(schema) = &call.schema {
            config.insert("responseMimeType".into(), json!("application/json"));
            config.insert("responseJsonSchema".into(), schema.clone());
        }
        if !config.is_empty() {
            body.insert("generationConfig".into(), Value::Object(config));
        }
        Ok(Value::Object(body))
    }

    /// Parses one JSONL output line `{ "key", "status", "response" }` from Vertex AI Batch Prediction.
    fn parse_batch_line(&self, line: &Value) -> Result<ModelResponse, ModelError> {
        if let Some(status) = line.get("status").and_then(Value::as_str)
            && !status.is_empty()
        {
            return Err(self
                .who
                .provider_said(None, None, "batch request failed", Some(status.to_string())));
        }
        let resp = line
            .get("response")
            .filter(|v| !v.is_null())
            .ok_or_else(|| self.who.invalid("a result with neither `response` nor `status`"))?;

        let candidate = resp
            .pointer("/candidates/0")
            .ok_or_else(|| self.who.invalid("a batch response with no candidate"))?;

        let mut text = String::new();
        let mut reasoning = Vec::new();
        if let Some(parts) = candidate.pointer("/content/parts").and_then(Value::as_array) {
            for part in parts {
                if let Some(t) = part.get("text").and_then(Value::as_str) {
                    if part.get("thought").and_then(Value::as_bool) == Some(true) {
                        reasoning.push(json!({ "type": "thought", "summary": [{ "type": "text", "text": t }] }));
                    } else {
                        text.push_str(t);
                    }
                }
            }
        }

        let finish_reason = candidate.get("finishReason").and_then(Value::as_str);
        let stop_reason = match finish_reason {
            Some("STOP") | None => StopReason::End,
            Some("MAX_TOKENS") => StopReason::MaxTokens,
            Some("SAFETY" | "RECITATION" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII") => StopReason::Refused,
            Some(_) => StopReason::Other,
        };

        let usage = resp
            .get("usageMetadata")
            .map(|u| {
                let count = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
                let input = count("promptTokenCount");
                let cached = count("cachedContentTokenCount");
                let output = count("candidatesTokenCount");
                let thought = count("thoughtsTokenCount");
                Usage {
                    input_tokens: input.saturating_sub(cached),
                    output_tokens: output + thought,
                    reasoning_tokens: thought,
                    cache_read_tokens: cached,
                    cache_write_tokens: 0,
                }
            })
            .unwrap_or_default();

        Ok(ModelResponse {
            message: (!text.is_empty()).then_some(text),
            structured: None,
            reasoning,
            media: vec![],
            tools_call: vec![],
            logprobs: vec![],
            stop_reason,
            stop_detail: finish_reason.map(str::to_string),
            info: ResponseInfo {
                provider: self.who.provider.to_string(),
                model: self.model.clone(),
                usage,
                // the time of one request inside a batch is not measurable: 0
                execution_time: 0.0,
                corrections: None,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{gcs_host, split_gcs};

    #[test]
    fn split_gcs_valid_and_invalid() {
        assert_eq!(split_gcs("gs://my-bucket"), Some(("my-bucket".into(), String::new())));
        assert_eq!(split_gcs("gs://my-bucket/"), Some(("my-bucket".into(), String::new())));
        assert_eq!(
            split_gcs("gs://my-bucket/in/prefix"),
            Some(("my-bucket".into(), "in/prefix/".into()))
        );
        assert_eq!(
            split_gcs("gs://my-bucket/in/prefix/"),
            Some(("my-bucket".into(), "in/prefix/".into()))
        );
        assert_eq!(split_gcs("s3://my-bucket/in"), None);
        assert_eq!(split_gcs("gs://"), None);
        assert_eq!(split_gcs("gs:///prefix"), None);
        assert_eq!(gcs_host("gs://my-bucket/in"), Ok("storage.googleapis.com".into()));
        assert!(gcs_host("https://example.com").is_err());
    }
}
