/// The configuration of a service with this `allowed_env` and the password in this variable.
fn read(allowed_env: &str, var: &str) -> Result<a_graph::service::ServiceConfig, a_graph::error::Errors> {
    a_graph::service::ServiceConfig::read(&format!(
        "port: 1\ndata_dir: d\nallowed_hosts: [api.example.com]\nallowed_env: {allowed_env}\nallowed_ambient: []\nauth_token: {{ env: {var} }}"
    ))
}

/// The (rule, path) of every error, once checked that none of them shows the password.
fn errors(allowed_env: &str, var: &str) -> Vec<(String, String)> {
    let errors = read(allowed_env, var).unwrap_err();
    assert!(!errors.to_string().contains("hidden"), "{errors}");
    errors
        .0
        .iter()
        .map(|e| (e.rule.code().to_string(), e.path.to_string()))
        .collect()
}

fn one(rule: &str, path: &str) -> Vec<(String, String)> {
    vec![(rule.to_string(), path.to_string())]
}

/// The service does not start when the variable of `auth_token` is not set, when its value is not a bearer token, or when
/// `allowed_env` lists it too. No error, and no `Debug` of the configuration, shows the value.
#[test]
fn auth_config() {
    // SAFETY: no other test reads or writes these variables.
    let set = |var: &str, value: &str| unsafe { std::env::set_var(var, value) };
    assert_eq!(
        errors("{}", "A_GRAPH_TEST_AUTH_NOT_SET"),
        one("env_missing", "auth_token")
    );
    for value in [
        "",
        "=",
        "hidden word",
        "hidden\n",
        " hidden",
        "hidden\u{e8}",
        "hid=hidden",
        "hidden,",
    ] {
        set("A_GRAPH_TEST_AUTH_BAD", value);
        assert_eq!(
            errors("{}", "A_GRAPH_TEST_AUTH_BAD"),
            one("bad_value", "auth_token"),
            "{value:?}"
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        // SAFETY: as above.
        unsafe { std::env::set_var("A_GRAPH_TEST_AUTH_BYTES", std::ffi::OsStr::from_bytes(b"hidden\xff")) };
        assert_eq!(errors("{}", "A_GRAPH_TEST_AUTH_BYTES"), one("bad_value", "auth_token"));
    }

    set("A_GRAPH_TEST_AUTH_GOOD", "hidden-._~+/09AZ==");
    assert_eq!(
        errors(
            "{ A_GRAPH_TEST_AUTH_GOOD: [api.example.com] }",
            "A_GRAPH_TEST_AUTH_GOOD"
        ),
        one("bad_value", "allowed_env.A_GRAPH_TEST_AUTH_GOOD")
    );
    let config = read("{ OTHER: [api.example.com] }", "A_GRAPH_TEST_AUTH_GOOD").unwrap();
    assert!(!format!("{config:?}").contains("hidden"), "{config:?}");
    let token = config.auth_token.unwrap();
    assert!(token.matches(b"hidden-._~+/09AZ=="));
    assert!(!token.matches(b"hidden-._~+/09AZ=") && !token.matches(b""));
}
