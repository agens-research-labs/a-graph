use super::*;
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

/// Cancelling a Vertex AI batch job sends POST .../{job_id}:cancel.
#[tokio::test]
async fn vertex_batch_cancel() {
    let (base, seen) = serve(|_| Resp::ok("{}")).await;
    vertex_batch_client(&base).cancel_batch("job99").await.unwrap();
    let sent = seen.lock().unwrap()[0].clone();
    assert_eq!(
        (sent.method.as_str(), sent.path.as_str()),
        (
            "POST",
            "/v1/projects/my-project/locations/us-central1/batchPredictionJobs/job99:cancel"
        )
    );
}

/// A refused cancel (409) is treated as Ok when the job is already terminal or cancelling, and as
/// an error when the job is still running.
#[tokio::test]
async fn vertex_batch_cancel_refused() {
    for state in [
        "JOB_STATE_SUCCEEDED",
        "JOB_STATE_PARTIALLY_SUCCEEDED",
        "JOB_STATE_FAILED",
        "JOB_STATE_CANCELLED",
        "JOB_STATE_CANCELLING",
        "JOB_STATE_EXPIRED",
    ] {
        let (base, _) = serve(move |req: &Req| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/projects/my-project/locations/us-central1/batchPredictionJobs/job99") => {
                Resp::ok(json!({ "name": "job99", "state": state }).to_string())
            }
            _ => Resp::status(409, r#"{"error":{"status":"FAILED_PRECONDITION","message":"done"}}"#),
        })
        .await;
        let r = vertex_batch_client(&base).cancel_batch("job99").await;
        assert!(r.is_ok(), "{state}: {r:?}");
    }

    let (base, _) = serve(|req: &Req| match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/projects/my-project/locations/us-central1/batchPredictionJobs/job99") => {
            Resp::ok(json!({ "name": "job99", "state": "JOB_STATE_RUNNING" }).to_string())
        }
        _ => Resp::status(409, r#"{"error":{"status":"FAILED_PRECONDITION","message":"busy"}}"#),
    })
    .await;
    assert!(vertex_batch_client(&base).cancel_batch("job99").await.is_err());
}
