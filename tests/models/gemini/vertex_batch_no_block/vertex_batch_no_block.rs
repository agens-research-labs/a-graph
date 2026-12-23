use super::*;

/// Vertex AI (publisher google) requires a `batch` block to run batch groups; with a `batch` block,
/// `check` accepts `batch: true` and `destinations` includes `storage.googleapis.com` (refusing
/// non-`gs://` URIs).
#[test]
fn vertex_batch_no_block() {
    let m_no_batch = vertex_model("us-central1");
    let g_no_batch = Gemini::vertex(&m_no_batch, &Path::root()).unwrap();
    let req = ModelRequirements {
        batch: true,
        ..Default::default()
    };
    let err = g_no_batch.check(&req).unwrap_err();
    assert!(err.to_string().contains("no `batch` block"), "{err}");

    let mut m_batch = vertex_model("us-central1");
    m_batch.batch = Some(VertexBatch {
        input_uri: "gs://in-bucket/in/".into(),
        output_uri_prefix: "gs://out-bucket/out/".into(),
    });
    let g_batch = Gemini::vertex(&m_batch, &Path::root()).unwrap();
    assert!(g_batch.check(&req).is_ok());

    let dests = Model::VertexAi(m_batch).destinations(&Path::root());
    let hosts: Vec<String> = dests
        .into_iter()
        .filter_map(|d| match d.target {
            a_graph::network::Target::Host(Ok(h)) => Some(h),
            _ => None,
        })
        .collect();
    assert!(
        hosts.contains(&"us-central1-aiplatform.googleapis.com".to_string()),
        "{hosts:?}"
    );
    assert!(hosts.contains(&"storage.googleapis.com".to_string()), "{hosts:?}");

    let mut m_bad = vertex_model("us-central1");
    m_bad.batch = Some(VertexBatch {
        input_uri: "s3://wrong-scheme/in/".into(),
        output_uri_prefix: "gs://out-bucket/out/".into(),
    });
    let bad_dests = Model::VertexAi(m_bad).destinations(&Path::root());
    assert!(
        bad_dests
            .iter()
            .any(|d| matches!(d.target, a_graph::network::Target::Host(Err(_))))
    );
}
