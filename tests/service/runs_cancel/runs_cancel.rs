use std::time::Duration;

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

/// DELETE /runs/{id} cancels an active run (202 -> failed with `run_cancelled` + SSE `error`),
/// returns 200 with its state on an already ended run, and 404 on an unknown id.
#[tokio::test]
async fn runs_cancel() {
    let (model, _) = listen_slowly(Duration::from_secs(30), |_| Resp::ok(answer("late"))).await;
    let s = start(&config_path()).await;
    let client = reqwest::Client::new();

    // Unknown id -> 404
    let r404 = client
        .delete(format!("http://127.0.0.1:{}/runs/no-such-run", s.port))
        .send()
        .await
        .unwrap();
    assert_eq!(r404.status().as_u16(), 404);

    // Start a slow run, attach an SSE watcher, then cancel it
    let (code, body) = s
        .start_run(json!({ "yml": read("graph.yml", &[("model", model)]), "message": "wait" }))
        .await;
    assert_eq!(code, 202);
    let id = body["run"].as_str().unwrap().to_string();

    let port = s.port;
    let id_for_sse = id.clone();
    let sse = tokio::spawn(async move {
        let text = reqwest::get(format!("http://127.0.0.1:{port}/runs/{id_for_sse}/events"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        parse_sse(&text)
    });

    tokio::time::sleep(Duration::from_millis(100)).await;
    let r202 = client
        .delete(format!("http://127.0.0.1:{}/runs/{id}", s.port))
        .send()
        .await
        .unwrap();
    assert_eq!(r202.status().as_u16(), 202);
    let cancel_body: Value = r202.json().await.unwrap();
    assert_eq!(cancel_body, json!({ "state": "cancelling" }));

    let state = s.finished(&id).await;
    assert_eq!(state["state"], "failed", "{state}");
    assert_eq!(state["errors"][0]["rule"], "run_cancelled", "{state}");

    let events = sse.await.unwrap();
    let last = events.last().expect("expected terminal SSE event");
    assert_eq!(last.0, "error", "{events:?}");
    assert_eq!(last.1["errors"][0]["rule"], "run_cancelled", "{last:?}");

    // DELETE on an already ended run -> 200 with its state
    let r200 = client
        .delete(format!("http://127.0.0.1:{}/runs/{id}", s.port))
        .send()
        .await
        .unwrap();
    assert_eq!(r200.status().as_u16(), 200);
    let ended_body: Value = r200.json().await.unwrap();
    assert_eq!(ended_body["state"], "failed");
    assert_eq!(ended_body["errors"][0]["rule"], "run_cancelled");
}
