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

/// Reconnecting to `GET /runs/{id}/events` with `Last-Event-ID` skips earlier events and delivers
/// only the remaining ones up to `result`.
#[tokio::test]
async fn runs_sse_resume() {
    let (model, _) = listen(|_| Resp::ok(answer("ok"))).await;
    let s = start(&config_path()).await;
    let (_, body) = s
        .start_run(json!({ "yml": read("graph.yml", &[("model", model)]), "message": "hi" }))
        .await;
    let id = body["run"].as_str().unwrap().to_string();

    let all = s.events(&id).await;
    assert!(all.len() >= 5, "expected multiple events, got {all:?}");

    let resumed_text = reqwest::Client::new()
        .get(format!("http://127.0.0.1:{}/runs/{id}/events", s.port))
        .header("Last-Event-ID", "2")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let resumed = parse_sse(&resumed_text);

    assert_eq!(resumed.len(), all.len() - 3, "should skip ids 0, 1, 2");
    assert_eq!(resumed, all[3..]);
    assert_eq!(resumed.last().unwrap().0, "result");
}
