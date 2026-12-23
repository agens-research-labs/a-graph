use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

struct StaticToken;

#[async_trait::async_trait]
impl TokenSource for StaticToken {
    async fn token(&self) -> Result<String, String> {
        Ok("test-bearer-token".into())
    }
}

fn vertex_batch_client(base: &str) -> Gemini {
    let mut m = vertex_model("us-central1");
    m.batch = Some(VertexBatch {
        input_uri: "gs://in-bucket/in/".into(),
        output_uri_prefix: "gs://out-bucket/out/".into(),
    });
    Gemini::vertex(&m, &Path::root().key("models").idx(0))
        .unwrap()
        .with_token_source(Box::new(StaticToken))
        .with_batch_urls(
            format!("{base}/v1/projects/my-project/locations/us-central1/batchPredictionJobs"),
            base,
        )
        .with_poll_interval(Duration::from_millis(5))
}

/// Full Vertex AI Gemini batch flow: upload JSONL to GCS, create BatchPredictionJob, poll until
/// SUCCEEDED, list and download predictions JSONL from GCS, and match both ok and per-row error results.
#[tokio::test]
async fn vertex_batch_flow() {
    let polls = Arc::new(AtomicUsize::new(0));
    let polls_srv = Arc::clone(&polls);
    let uploaded = Arc::new(Mutex::new(String::new()));
    let uploaded_srv = Arc::clone(&uploaded);

    let (base, seen) = serve(move |req: &Req| {
        if req.method == "POST" && req.path.starts_with("/upload/storage/v1/b/in-bucket/o") {
            *uploaded_srv.lock().unwrap() = req.body.clone();
            return Resp::ok(r#"{"name":"in/a-graph.jsonl"}"#);
        }
        if req.method == "POST" && req.path == "/v1/projects/my-project/locations/us-central1/batchPredictionJobs" {
            return Resp::ok(
                json!({
                    "name": "projects/my-project/locations/us-central1/batchPredictionJobs/job99",
                    "state": "JOB_STATE_PENDING"
                })
                .to_string(),
            );
        }
        if req.method == "GET" && req.path == "/v1/projects/my-project/locations/us-central1/batchPredictionJobs/job99"
        {
            let n = polls_srv.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return Resp::ok(json!({ "name": "job99", "state": "JOB_STATE_RUNNING" }).to_string());
            }
            return Resp::ok(
                json!({
                    "name": "job99",
                    "state": "JOB_STATE_SUCCEEDED",
                    "outputInfo": { "gcsOutputDirectory": "gs://out-bucket/out/prediction-1" }
                })
                .to_string(),
            );
        }
        if req.method == "GET" && req.path.starts_with("/storage/v1/b/out-bucket/o?prefix=") {
            return Resp::ok(
                json!({
                    "items": [
                        { "name": "out/prediction-1/predictions.jsonl" },
                        { "name": "out/prediction-1/metadata.json" }
                    ]
                })
                .to_string(),
            );
        }
        if req.method == "GET" && req.path.contains("predictions.jsonl") {
            let line1 = json!({
                "key": "REC00000000",
                "status": "",
                "response": {
                    "candidates": [{
                        "content": {
                            "role": "model",
                            "parts": [
                                { "text": "thinking...", "thought": true },
                                { "text": "{\"a\": 42}" }
                            ]
                        },
                        "finishReason": "STOP"
                    }],
                    "usageMetadata": {
                        "promptTokenCount": 15,
                        "cachedContentTokenCount": 5,
                        "candidatesTokenCount": 8,
                        "thoughtsTokenCount": 4
                    }
                }
            });
            let line2 = json!({
                "key": "REC00000001",
                "status": "quota exceeded for record"
            });
            return Resp::ok(format!("{line1}\n{line2}\n"));
        }
        Resp::status(404, "{}")
    })
    .await;

    let mut inv1 = call("first question");
    inv1.system = "be concise".into();
    inv1.schema = Some(json!({
        "type": "object",
        "properties": { "a": { "type": "integer" } },
        "required": ["a"],
        "additionalProperties": false
    }));
    inv1.reasoning = Some(Reasoning::Low);
    inv1.max_tokens = Some(100);

    let mut inv2 = call("second question");
    inv2.schema = Some(json!({
        "type": "object",
        "properties": { "b": { "type": "string" } },
        "required": ["b"],
        "additionalProperties": false
    }));

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let results = vertex_batch_client(&base)
        .invoke_batch(
            vec![
                BatchRequest {
                    id: "r1".into(),
                    invocation: inv1,
                },
                BatchRequest {
                    id: "r2".into(),
                    invocation: inv2,
                },
            ],
            tx,
        )
        .await
        .unwrap();

    // Check uploaded JSONL format
    let raw_jsonl = uploaded.lock().unwrap().clone();
    let lines: Vec<Value> = raw_jsonl.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["key"], "REC00000000");
    assert_eq!(
        lines[0]["request"]["generationConfig"]["responseMimeType"],
        "application/json"
    );
    assert_eq!(
        lines[0]["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "LOW"
    );
    assert_eq!(
        lines[0]["request"]["systemInstruction"]["parts"][0]["text"],
        "be concise"
    );

    // Check results
    assert_eq!(results.len(), 2);
    let ok = results[0].result.as_ref().unwrap();
    assert_eq!(results[0].id, "r1");
    assert_eq!(ok.message.as_deref(), Some("{\"a\": 42}"));
    assert_eq!(ok.reasoning.len(), 1);
    assert_eq!(ok.stop_reason, StopReason::End);
    assert_eq!(ok.info.usage.input_tokens, 10);
    assert_eq!(ok.info.usage.cache_read_tokens, 5);
    assert_eq!(ok.info.usage.output_tokens, 12);
    assert_eq!(ok.info.usage.reasoning_tokens, 4);

    assert_eq!(results[1].id, "r2");
    assert!(matches!(results[1].result, Err(ModelError::Provider { .. })));

    // Check emitted BatchEvents
    let mut evs = Vec::new();
    while let Ok(e) = rx.try_recv() {
        evs.push(e);
    }
    assert_eq!(
        evs,
        vec![
            BatchEvent::Creating { requests: 2 },
            BatchEvent::Submitted {
                batch_id: "job99".into(),
                requests: 2
            },
            BatchEvent::Status {
                batch_id: "job99".into(),
                status: "JOB_STATE_RUNNING".into()
            },
            BatchEvent::Status {
                batch_id: "job99".into(),
                status: "JOB_STATE_SUCCEEDED".into()
            },
            BatchEvent::Finished {
                batch_id: "job99".into(),
                outcome: BatchOutcome::Completed
            },
        ]
    );

    // Verify uploaded JSONL uses responseJsonSchema (not deprecated responseSchema) with additionalProperties: false
    let uploaded_text = uploaded.lock().unwrap().clone();
    let first_record: Value = serde_json::from_str(uploaded_text.lines().next().unwrap()).unwrap();
    assert_eq!(
        first_record["request"]["generationConfig"]["responseJsonSchema"]["additionalProperties"],
        json!(false)
    );
    assert!(
        first_record["request"]["generationConfig"]
            .get("responseSchema")
            .is_none()
    );

    // Bearer token was sent on all requests
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .all(|r| r.headers.contains("authorization: bearer test-bearer-token"))
    );
}

/// When output JSONL omits `key` and echoes only `request` (as documented on the Vertex AI batch
/// prediction page), responses are still matched back to their requests even when out of order.
#[tokio::test]
async fn vertex_batch_matches_by_request_without_key() {
    let uploaded = Arc::new(Mutex::new(Vec::<Value>::new()));
    let uploaded_srv = Arc::clone(&uploaded);

    let (base, _) = serve(move |req: &Req| {
        if req.method == "POST" && req.path.starts_with("/upload/storage/v1/b/in-bucket/o") {
            let recs: Vec<Value> = req
                .body
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| serde_json::from_str::<Value>(l).unwrap()["request"].clone())
                .collect();
            *uploaded_srv.lock().unwrap() = recs;
            return Resp::ok(r#"{"name":"in/a-graph.jsonl"}"#);
        }
        if req.method == "POST" && req.path == "/v1/projects/my-project/locations/us-central1/batchPredictionJobs" {
            return Resp::ok(
                json!({
                    "name": "projects/my-project/locations/us-central1/batchPredictionJobs/job100",
                    "state": "JOB_STATE_SUCCEEDED",
                    "outputInfo": { "gcsOutputDirectory": "gs://out-bucket/out/prediction-2" }
                })
                .to_string(),
            );
        }
        if req.method == "GET" && req.path == "/v1/projects/my-project/locations/us-central1/batchPredictionJobs/job100"
        {
            return Resp::ok(
                json!({
                    "name": "job100",
                    "state": "JOB_STATE_SUCCEEDED",
                    "outputInfo": { "gcsOutputDirectory": "gs://out-bucket/out/prediction-2" }
                })
                .to_string(),
            );
        }
        if req.method == "GET" && req.path.starts_with("/storage/v1/b/out-bucket/o?prefix=") {
            return Resp::ok(json!({ "items": [{ "name": "out/prediction-2/predictions.jsonl" }] }).to_string());
        }
        if req.method == "GET" && req.path.contains("predictions.jsonl") {
            let recs = uploaded_srv.lock().unwrap();
            // Return out of order (second before first) and WITHOUT any `key` field
            let line_b = json!({
                "status": "",
                "request": recs[1],
                "response": { "candidates": [{ "content": { "role": "model", "parts": [{ "text": "ans-2" }] }, "finishReason": "STOP" }] }
            });
            let line_a = json!({
                "status": "",
                "request": recs[0],
                "response": { "candidates": [{ "content": { "role": "model", "parts": [{ "text": "ans-1" }] }, "finishReason": "STOP" }] }
            });
            return Resp::ok(format!("{line_b}\n{line_a}\n"));
        }
        Resp::status(404, "{}")
    })
    .await;

    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let results = vertex_batch_client(&base)
        .invoke_batch(
            vec![
                BatchRequest {
                    id: "r1".into(),
                    invocation: call("q1"),
                },
                BatchRequest {
                    id: "r2".into(),
                    invocation: call("q2"),
                },
            ],
            tx,
        )
        .await
        .unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].id, "r1");
    assert_eq!(results[0].result.as_ref().unwrap().message.as_deref(), Some("ans-1"));
    assert_eq!(results[1].id, "r2");
    assert_eq!(results[1].result.as_ref().unwrap().message.as_deref(), Some("ans-2"));
}
