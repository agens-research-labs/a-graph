use crate::common::service::*;

fn dir() -> &'static std::path::Path {
    std::path::Path::new(file!()).parent().unwrap()
}

fn read(name: &str, ports: &[(&str, u16)]) -> String {
    with_ports(&std::fs::read_to_string(dir().join(name)).unwrap(), ports)
}

fn config_path() -> String {
    dir().join("service.yml").to_string_lossy().to_string()
}

/// POST /runs/{id}/resume returns 400 on malformed JSON, 404 on unknown run id,
/// and 409 (`run_not_waiting`) when the run is not suspended waiting for input.
#[tokio::test]
async fn runs_resume() {
    let (model, _) = listen(|_| Resp::ok(answer("ok"))).await;
    let s = start(&config_path()).await;
    let client = reqwest::Client::new();

    // Malformed body -> 400
    let r400 = client
        .post(format!("http://127.0.0.1:{}/runs/any/resume", s.port))
        .json(&json!({ "wrong": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(r400.status().as_u16(), 400);

    // Unknown run id -> 404
    let r404 = client
        .post(format!("http://127.0.0.1:{}/runs/no-such-run/resume", s.port))
        .json(&json!({ "input": "approved" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r404.status().as_u16(), 404);

    // Existing run not waiting -> 409 with `run_not_waiting`
    let (_, body) = s
        .start_run(json!({ "yml": read("graph.yml", &[("model", model)]), "message": "hi" }))
        .await;
    let id = body["run"].as_str().unwrap().to_string();
    let _ = s.finished(&id).await;

    let r409 = client
        .post(format!("http://127.0.0.1:{}/runs/{id}/resume", s.port))
        .json(&json!({ "input": "approved" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r409.status().as_u16(), 409);
    let err_body: Value = r409.json().await.unwrap();
    assert_eq!(err_body["errors"][0]["rule"], "run_not_waiting", "{err_body}");
}
