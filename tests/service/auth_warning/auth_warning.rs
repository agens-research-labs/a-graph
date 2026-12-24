use crate::common::cli::{a_graph, ported};

/// A service without `auth_token` says so when it starts; a service with it does not, and never writes the password. The
/// port is taken by the test, so that the service ends (3) after the lines it writes at the start.
#[tokio::test]
async fn auth_warning() {
    // SAFETY: no other test reads or writes this variable.
    unsafe { std::env::set_var("A_GRAPH_TEST_AUTH_WARNING", "the-password") };
    let taken = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let dir = std::path::Path::new(file!()).parent().unwrap();
    for (name, warned) in [("without.yml", true), ("with.yml", false)] {
        let config = ported(&dir.join(name).to_string_lossy(), &[("service", port)]);
        let r = a_graph(&["--serve", &config], None).await;
        assert_eq!(r.code, 3, "{name}: {}", r.stderr);
        assert!(r.stderr.contains("listening on port"), "{name}: {}", r.stderr);
        assert_eq!(r.stderr.contains("no auth_token"), warned, "{name}: {}", r.stderr);
        assert!(!r.stderr.contains("the-password"), "{name}: {}", r.stderr);
    }
}
