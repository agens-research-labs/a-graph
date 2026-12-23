use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use a_graph::{Rule, run};
use serde_json::json;

use crate::common::http::{Resp, serve};

fn ollama_ok(text: &str, in_tok: u64, out_tok: u64) -> String {
    json!({
        "model": "m",
        "message": { "role": "assistant", "content": text },
        "done": true,
        "done_reason": "stop",
        "prompt_eval_count": in_tok,
        "eval_count": out_tok
    })
    .to_string()
}

fn two_node_yml(url: &str, extra_graph: &str) -> String {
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
observability: {{ level: debug }}
verbose: {{ level: off }}
models:
  - id: m
    provider: ollama
    model: m
    host: {url}
    input: [text]
    output: [text]
graph:
{extra_graph}  nodes:
    - id: a
      model: {{ id: m }}
      message:
        input: {{ user_message: true }}
        output: {{ node: true }}
    - id: b
      model: {{ id: m }}
      message:
        input: {{ agent_message: true }}
        output: {{ assistant_message: true }}
  edges:
    - start: a
    - end: b
"#
    )
}

#[tokio::test]
async fn max_model_calls_stops_before_second_call() {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_c = Arc::clone(&hits);
    let (url, _) = serve(move |_| {
        hits_c.fetch_add(1, Ordering::SeqCst);
        Resp::ok(ollama_ok("ok", 5, 5))
    })
    .await;

    let program = Arc::new(run::build(&two_node_yml(&url, "  max_model_calls: 1\n")).unwrap());
    let err = program.run("hi").await.unwrap_err();
    assert_eq!(err.rule, Rule::QuotaExceeded, "{err}");
    assert_eq!(hits.load(Ordering::SeqCst), 1, "second call must not be sent");
}

#[tokio::test]
async fn max_total_tokens_keeps_paid_answer_and_emits_model_call() {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_c = Arc::clone(&hits);
    let (url, _) = serve(move |_| {
        hits_c.fetch_add(1, Ordering::SeqCst);
        // 10 tokens > limit of 5, but already paid so node a finishes cleanly and node b is refused
        Resp::ok(ollama_ok("paid", 5, 5))
    })
    .await;

    let mut program = run::build(&two_node_yml(&url, "  max_total_tokens: 5\n")).unwrap();
    let seen_events = Arc::new(Mutex::new(Vec::<String>::new()));
    let se = Arc::clone(&seen_events);
    program.observer = Some(Arc::new(move |ev| {
        se.lock().unwrap().push(ev.code.clone());
    }));

    let err = Arc::new(program).run("hi").await.unwrap_err();
    assert_eq!(err.rule, Rule::QuotaExceeded, "{err}");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let evs = seen_events.lock().unwrap();
    assert!(
        evs.iter().any(|c| c == "model.call"),
        "model.call must be emitted: {evs:?}"
    );
    assert!(
        evs.iter().any(|c| c == "node.end"),
        "node a must finish cleanly: {evs:?}"
    );
}

#[tokio::test]
async fn parallel_group_respects_max_model_calls() {
    let (url, _) = serve(|_| Resp::ok(ollama_ok("ok", 10, 10))).await;
    let yml = format!(
        r#"graph_spec: "1.0"
passport:
  adl:
    adl_spec: "0.3.0"
    name: t
    description: t
    version: "1.0.0"
    data_classification: {{ sensitivity: public }}
    permissions: {{ network: {{ allowed_hosts: [127.0.0.1] }} }}
observability: {{ level: error }}
verbose: {{ level: off }}
models:
  - id: m
    provider: ollama
    model: m
    host: {url}
    input: [text]
    output: [text]
graph:
  max_model_calls: 2
  nodes:
    - id: start_n
      model: {{ id: m }}
      message: {{ input: {{ user_message: true }}, output: {{ node: true }} }}
    - id: b1
      model: {{ id: m }}
      message: {{ input: {{ agent_message: true }}, output: {{ node: true }} }}
    - id: b2
      model: {{ id: m }}
      message: {{ input: {{ agent_message: true }}, output: {{ node: true }} }}
    - id: out_n
      model: {{ id: m }}
      message: {{ input: {{ agent_message: true }}, output: {{ assistant_message: true }} }}
  edges:
    - parallel:
        - in: start_n
        - fan:
            - next: b1
            - next: b2
        - out: out_n
"#
    );
    let program = Arc::new(run::build(&yml).unwrap());
    let err = program.run("hi").await.unwrap_err();
    assert_eq!(err.rule, Rule::QuotaExceeded, "{err}");
}

#[tokio::test]
async fn batch_group_counts_towards_max_model_calls() {
    // SAFETY: test-only env var for mock openai server.
    unsafe { std::env::set_var("A_GRAPH_TEST_QUOTA_OPENAI", "test-key") };
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_c = Arc::clone(&hits);
    let (url, _) = serve(move |_| {
        hits_c.fetch_add(1, Ordering::SeqCst);
        Resp::ok(
            json!({
                "id": "resp_1",
                "status": "completed",
                "output": [{ "type": "message", "content": [{ "type": "output_text", "text": "in" }] }],
                "usage": { "input_tokens": 1, "output_tokens": 1 }
            })
            .to_string(),
        )
    })
    .await;
    let yml = format!(
        r#"graph_spec: "1.0"
passport:
  adl:
    adl_spec: "0.3.0"
    name: t
    description: t
    version: "1.0.0"
    data_classification: {{ sensitivity: public }}
    permissions: {{ network: {{ allowed_hosts: [127.0.0.1] }} }}
observability: {{ level: error }}
verbose: {{ level: off }}
models:
  - id: m
    provider: openai
    model: gpt-5-mini
    api_key: {{ env: A_GRAPH_TEST_QUOTA_OPENAI }}
    host: {url}
    input: [text]
    output: [text]
graph:
  max_model_calls: 2
  nodes:
    - id: start_n
      model: {{ id: m }}
      message: {{ input: {{ user_message: true }}, output: {{ node: true }} }}
    - id: b1
      model: {{ id: m }}
      message: {{ input: {{ agent_message: true }}, output: {{ node: true }} }}
    - id: b2
      model: {{ id: m }}
      message: {{ input: {{ agent_message: true }}, output: {{ node: true }} }}
    - id: out_n
      model: {{ id: m }}
      message: {{ input: {{ agent_message: true }}, output: {{ assistant_message: true }} }}
  edges:
    - batch:
        - in: start_n
        - fan:
            - next: b1
            - next: b2
        - out: out_n
"#
    );
    let program = Arc::new(run::build(&yml).unwrap());
    // start_n uses 1 call; the 2-branch batch needs 2 calls (total 3 > 2) and is refused before submission
    let err = program.run("hi").await.unwrap_err();
    assert_eq!(err.rule, Rule::QuotaExceeded, "{err}");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "batch must not be submitted when over quota"
    );
}

#[test]
fn invalid_quota_values_refused_at_load() {
    for bad in ["0", "-5"] {
        let yml = two_node_yml("http://127.0.0.1:11434", &format!("  max_total_tokens: {bad}\n"));
        let errs = run::build(&yml).err().expect("expected invalid quota error");
        assert!(
            errs.0.iter().any(|e| e.rule == Rule::BadValue),
            "bad value `{bad}` should fail with bad_value: {errs}"
        );
    }
    // Values above i64::MAX that fit in u64 are accepted (not misreported as "at least 1")
    let large_u64 = two_node_yml("http://127.0.0.1:11434", "  max_total_tokens: 10000000000000000000\n");
    assert!(run::build(&large_u64).is_ok());
}
