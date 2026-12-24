use crate::common::service::*;

fn dir() -> &'static std::path::Path {
    std::path::Path::new(file!()).parent().unwrap()
}

fn config_path() -> String {
    dir().join("service.yml").to_string_lossy().to_string()
}

/// Without the password every route but `GET /health` answers 401, and so do a path that does not exist and a method a
/// route does not have. `error="invalid_token"` is there only when a password was sent.
#[tokio::test]
async fn auth_refused() {
    // SAFETY: no other test reads or writes this variable.
    unsafe { std::env::set_var("A_GRAPH_TEST_AUTH_REFUSED", "the-password") };
    let s = start(&config_path()).await;
    let http = reqwest::Client::new();
    let missing = r#"Bearer realm="a-graph""#;
    let wrong = r#"Bearer realm="a-graph", error="invalid_token""#;
    let cases: [(&[&str], &str); 9] = [
        (&[], missing),
        (&["Basic dGhlLXBhc3N3b3Jk"], missing),
        (&["the-password"], missing),
        (&["Bearerthe-password"], missing),
        (&["Bearer the-password", "Bearer the-password"], missing),
        (&["Bearer"], wrong),
        (&["Bearer the-passwore"], wrong),
        (&["Bearer the-passwor"], wrong),
        (&["Bearer the-password2"], wrong),
    ];
    for (method, path) in [
        ("POST", "/run"),
        ("POST", "/runs"),
        ("GET", "/runs/r-nothing"),
        ("GET", "/runs/r-nothing/events"),
        ("GET", "/"),
        ("GET", "/nothing"),
        ("GET", "/health/"),
        ("GET", "/run"),
    ] {
        for (headers, challenge) in &cases {
            let mut request = http.request(method.parse().unwrap(), format!("http://127.0.0.1:{}{path}", s.port));
            for h in *headers {
                request = request.header("authorization", *h);
            }
            let r = request.send().await.unwrap();
            let at = format!("{method} {path} {headers:?}");
            assert_eq!(r.status().as_u16(), 401, "{at}");
            assert_eq!(r.headers()["www-authenticate"], *challenge, "{at}");
            let body = r.json::<Value>().await.unwrap();
            let e = &body["errors"][0];
            assert_eq!(
                (e["phase"].as_str(), e["path"].as_str(), e["rule"].as_str()),
                (Some("execution"), Some("<root>"), Some("unauthorized")),
                "{at}"
            );
            assert!(!body.to_string().contains("the-passwor"), "{at}: {body}");
        }
    }
    assert_eq!(s.get("/health").await.0, 200);
}
