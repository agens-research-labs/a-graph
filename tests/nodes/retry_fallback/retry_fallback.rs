use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use a_graph::{Rule, run};
use serde_json::json;

use crate::common::http::{Resp, serve};

fn ollama_ok(text: &str) -> String {
    json!({
        "model": "m",
        "message": { "role": "assistant", "content": text },
        "done": true,
        "done_reason": "stop",
        "prompt_eval_count": 1,
        "eval_count": 1
    })
    .to_string()
}

fn graph_yml(primary_url: &str, fallback_url: Option<&str>, retries: u32) -> String {
    let fb_model = match fallback_url {
        Some(url) => format!(
            "  - id: fb\n    provider: ollama\n    model: fb\n    host: {url}\n    input: [text]\n    output: [text]\n"
        ),
        None => String::new(),
    };
    let fb_field = if fallback_url.is_some() {
        "        fallback: [fb]\n"
    } else {
        ""
    };
    format!(
        r#"graph_spec: "1.0"
passport:
  adl:
    adl_spec: "0.3.0"
    name: t
    description: t
    version: "1.0.0"
    data_classification: {{ sensitivity: public }}
    permissions: {{ network: {{ allowed_hosts: [127.0.0.1] }} }}
observability: {{ level: info }}
verbose: {{ level: off }}
models:
  - id: main
    provider: ollama
    model: main
    host: {primary_url}
    input: [text]
    output: [text]
{fb_model}graph:
  nodes:
    - id: n
      model:
        id: main
        retries: {retries}
{fb_field}      message:
        input: {{ user_message: true }}
        output: {{ assistant_message: true }}
  edges:
    - start: n
"#
    )
}

#[tokio::test]
async fn retry_503_then_200() {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_c = Arc::clone(&hits);
    let (url, _) = serve(move |_| {
        if hits_c.fetch_add(1, Ordering::SeqCst) == 0 {
            Resp::status(503, r#"{"error":"overloaded"}"#)
        } else {
            Resp::ok(ollama_ok("recovered"))
        }
    })
    .await;

    let program = Arc::new(run::build(&graph_yml(&url, None, 1)).unwrap());
    let out = program.run("hi").await.unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    assert_eq!(out.items[0].message, Some(run::Content::Text("recovered".into())));
}

#[tokio::test]
async fn fallback_after_429_reports_fallback_in_node_end() {
    let (primary_url, _) = serve(|_| Resp::status(429, r#"{"error":"rate limited"}"#)).await;
    let (fb_url, _) = serve(|_| Resp::ok(ollama_ok("from fallback"))).await;

    let mut program = run::build(&graph_yml(&primary_url, Some(&fb_url), 0)).unwrap();
    let ended_model = Arc::new(Mutex::new(None::<String>));
    let ended_c = Arc::clone(&ended_model);
    program.observer = Some(Arc::new(move |ev| {
        if ev.code == "node.end"
            && let Some((_, v)) = ev.fields.iter().find(|(k, _)| k == "model")
        {
            *ended_c.lock().unwrap() = v.as_str().map(str::to_string);
        }
    }));

    let out = Arc::new(program).run("hi").await.unwrap();
    assert_eq!(out.items[0].message, Some(run::Content::Text("from fallback".into())));
    assert_eq!(ended_model.lock().unwrap().as_deref(), Some("fb"));
}

#[tokio::test]
async fn no_retry_on_400() {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_c = Arc::clone(&hits);
    let (url, _) = serve(move |_| {
        hits_c.fetch_add(1, Ordering::SeqCst);
        Resp::status(400, r#"{"error":"bad request"}"#)
    })
    .await;

    let program = Arc::new(run::build(&graph_yml(&url, None, 2)).unwrap());
    let err = program.run("hi").await.unwrap_err();
    assert_eq!(err.rule, Rule::ModelFailed);
    assert_eq!(hits.load(Ordering::SeqCst), 1, "400 must not be retried");
}

#[test]
fn fallback_checked_at_load_and_retries_capped() {
    // SAFETY: test-only env var for anthropic key.
    unsafe { std::env::set_var("A_GRAPH_TEST_FB_ANTHROPIC", "k") };
    let yml = r#"graph_spec: "1.0"
passport:
  adl:
    adl_spec: "0.3.0"
    name: t
    description: t
    version: "1.0.0"
    data_classification: { sensitivity: public }
    permissions: { network: { allowed_hosts: [127.0.0.1, api.anthropic.com] } }
observability: { level: error }
verbose: { level: off }
models:
  - id: main
    provider: ollama
    model: main
    host: http://127.0.0.1:11434
    input: [text]
    output: [text]
  - id: claude
    provider: anthropic
    model: claude-haiku-4-5
    api_key: { env: A_GRAPH_TEST_FB_ANTHROPIC }
    input: [text]
    output: [text]
graph:
  nodes:
    - id: n
      model:
        id: main
        retries: 11
        fallback: [claude]
      message:
        input: { user_message: true }
        output: { assistant_message: true }
  edges:
    - start: n
"#;
    let errs = run::build(yml).err().expect("expected load errors");
    assert!(
        errs.0
            .iter()
            .any(|e| e.rule == Rule::BadValue && e.path.to_string().contains("retries")),
        "expected retries cap error: {errs}"
    );

    let yml_fb = yml.replace("retries: 11", "retries: 1");
    let errs_fb = run::build(&yml_fb).err().expect("expected fallback check error");
    assert!(
        errs_fb
            .0
            .iter()
            .any(|e| e.rule == Rule::NotSupported && e.path.to_string().contains("model.fallback[0]")),
        "expected fallback check error at model.fallback[0]: {errs_fb}"
    );
}
