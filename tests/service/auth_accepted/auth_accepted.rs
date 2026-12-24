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

/// With the password the service works as without one: a graph runs, its state and its events are read, and a path that
/// does not exist is a 404. The name of the scheme is read in any case. `GET /health` needs no password.
#[tokio::test]
async fn auth_accepted() {
    // SAFETY: no other test reads or writes this variable.
    unsafe { std::env::set_var("A_GRAPH_TEST_AUTH_ACCEPTED", "the-password.1_~+/==") };
    let (model, _) = listen(|_| Resp::ok(answer("ok"))).await;
    let s = start(&config_path()).await;
    let http = reqwest::Client::new();
    let url = |path: &str| format!("http://127.0.0.1:{}{path}", s.port);
    let body = json!({ "yml": read("graph.yml", &[("model", model)]), "message": "how long?" });

    for scheme in ["Bearer", "bearer", "BEARER"] {
        let r = http
            .post(url("/run"))
            .header("authorization", format!("{scheme} the-password.1_~+/=="))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 200, "{scheme}");
        assert_eq!(r.json::<Value>().await.unwrap()["items"][0]["message"], "ok");
    }

    let password = "the-password.1_~+/==";
    let r = http
        .post(url("/runs"))
        .bearer_auth(password)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 202);
    let id = r.json::<Value>().await.unwrap()["run"].as_str().unwrap().to_string();
    // the stream closes when the run ends
    let r = http
        .get(url(&format!("/runs/{id}/events")))
        .bearer_auth(password)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(parse_sse(&r.text().await.unwrap()).last().unwrap().0, "result");
    let r = http
        .get(url(&format!("/runs/{id}")))
        .bearer_auth(password)
        .send()
        .await
        .unwrap();
    assert_eq!(r.json::<Value>().await.unwrap()["state"], "done");

    let r = http.get(url("/nothing")).bearer_auth(password).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 404);
    assert_eq!(s.get("/health").await, (200, json!({ "status": "ok" })));
}
