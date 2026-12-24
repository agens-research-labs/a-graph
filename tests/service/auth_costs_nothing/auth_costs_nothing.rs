use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

/// A request whose body never comes: its connection, still open.
async fn without_body(port: u16, route: &str, authorization: &str) -> tokio::net::TcpStream {
    let mut conn = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let head = format!(
        "POST {route} HTTP/1.1\r\nHost: 127.0.0.1\r\n{authorization}Content-Type: application/json\r\nContent-Length: 100\r\n\r\n"
    );
    conn.write_all(head.as_bytes()).await.unwrap();
    conn
}

/// The whole answer, read until the service closes the connection, within a second.
async fn refusal(port: u16, route: &str) -> String {
    let mut conn = without_body(port, route, "").await;
    let mut answer = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(1), conn.read_to_end(&mut answer))
        .await
        .unwrap_or_else(|_| panic!("{route}: no answer within a second"))
        .unwrap();
    String::from_utf8_lossy(&answer).to_string()
}

/// A request without the password is refused without waiting for its body, and the places of `max_reading_per_address`
/// and `max_runs` do not count for it: with all of them taken it is still a 401, not a 503.
#[tokio::test]
async fn auth_costs_nothing() {
    // SAFETY: no other test reads or writes this variable.
    unsafe { std::env::set_var("A_GRAPH_TEST_AUTH_COSTS_NOTHING", "the-password") };
    let (model, seen) = listen_slowly(std::time::Duration::from_secs(3), |_| Resp::ok(answer("ok"))).await;
    let s = start(&config_path()).await;
    for route in ["/run", "/runs"] {
        let text = refusal(s.port, route).await;
        assert!(text.starts_with("HTTP/1.1 401"), "{route}: {text}");
    }

    // the refused ones took no place: this run gets the only one, and holds it while its model answers
    let http = reqwest::Client::new();
    let r = http
        .post(format!("http://127.0.0.1:{}/runs", s.port))
        .bearer_auth("the-password")
        .json(&json!({ "yml": read("graph.yml", &[("model", model)]), "message": "how long?" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 202);
    assert!(
        wait_until(std::time::Duration::from_secs(2), || !seen.lock().unwrap().is_empty()).await,
        "the model was not called"
    );
    // with the password the service is busy, without it the answer is the same as before
    let r = http
        .post(format!("http://127.0.0.1:{}/runs", s.port))
        .bearer_auth("the-password")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 503);
    for route in ["/run", "/runs"] {
        let text = refusal(s.port, route).await;
        assert!(text.starts_with("HTTP/1.1 401"), "{route}: {text}");
    }
}
