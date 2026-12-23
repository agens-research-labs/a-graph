use std::sync::{Arc, Mutex};

use a_graph::{Rule, run};
use serde_json::{Value, json};

use crate::common::http::{Resp, serve};

fn anthropic_ok(text: &str) -> String {
    json!({
        "id": "msg_1",
        "type": "message",
        "role": "assistant",
        "model": "claude-haiku-4-5-20251001",
        "content": [{ "type": "text", "text": text }],
        "stop_reason": "end_turn",
        "usage": {
            "input_tokens": 10,
            "output_tokens": 5,
            "cache_read_input_tokens": 42,
            "cache_creation_input_tokens": 128
        }
    })
    .to_string()
}

#[tokio::test]
async fn prompt_cache_reaches_node_and_memory_summary() {
    // SAFETY: test-only env var for mock anthropic server.
    unsafe { std::env::set_var("A_GRAPH_TEST_CACHE_ANTHROPIC", "test-key") };
    let (url, seen) = serve(|_| Resp::ok(anthropic_ok("ok"))).await;
    let mem_path = std::env::temp_dir().join(format!("a_graph_cache_mem_{}.json", std::process::id()));
    let _ = std::fs::remove_file(&mem_path);
    let mem_str = mem_path.display().to_string();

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
observability: {{ level: info }}
verbose: {{ level: off }}
models:
  - id: claude
    provider: anthropic
    model: claude-haiku-4-5
    api_key: {{ env: A_GRAPH_TEST_CACHE_ANTHROPIC }}
    host: {url}
    input: [text]
    output: [text]
resources:
  prompts:
    - id: main_p
      cache: true
      content:
        system: "Node cached system."
        user: "{{{{mem}}}} {{{{user_message}}}}"
    - id: synt_p
      cache: true
      content:
        system: "Summary cached system."
        user: "{{{{synt}}}} {{{{chat}}}}"
external:
  memory:
    - id: mem
      provider: json_file
      path: "{mem_str}"
      chat: {{ length: 5 }}
      synt:
        length: 1
        model: claude
        prompt: synt_p
        max_tokens: 50
graph:
  nodes:
    - id: n
      model: {{ id: claude, max_tokens: 50 }}
      resources: {{ prompt: main_p }}
      external:
        memory:
          - id: mem
            read: {{ user: true, assistant: true }}
            write: {{ user: true, assistant: true }}
      message:
        input: {{ user_message: true }}
        output: {{ assistant_message: true }}
  edges:
    - start: n
"#
    );

    let mut program = run::build(&yml).unwrap();
    let cache_fields = Arc::new(Mutex::new((0u64, 0u64)));
    let cf = Arc::clone(&cache_fields);
    program.observer = Some(Arc::new(move |ev| {
        if ev.code == "node.end" {
            let r = ev
                .fields
                .iter()
                .find(|(k, _)| k == "cache_read_tokens")
                .and_then(|(_, v)| v.as_u64())
                .unwrap_or(0);
            let w = ev
                .fields
                .iter()
                .find(|(k, _)| k == "cache_write_tokens")
                .and_then(|(_, v)| v.as_u64())
                .unwrap_or(0);
            *cf.lock().unwrap() = (r, w);
        }
    }));

    let program = Arc::new(program);
    program.run("first").await.unwrap();
    // Second run triggers memory synthesis (`synt.length: 1`)
    program.run("second").await.unwrap();
    let _ = std::fs::remove_file(&mem_path);

    assert_eq!(*cache_fields.lock().unwrap(), (42, 128));

    let reqs = seen.lock().unwrap();
    assert!(
        reqs.len() >= 3,
        "expected node calls + memory summary call, got {}",
        reqs.len()
    );
    let mut saw_node_cache = false;
    let mut saw_synt_cache = false;
    for r in reqs.iter() {
        let body: Value = serde_json::from_str(&r.body).unwrap();
        if body["system"]
            == json!([{
                "type": "text",
                "text": "Node cached system.",
                "cache_control": { "type": "ephemeral" }
            }])
        {
            saw_node_cache = true;
        }
        if body["system"]
            == json!([{
                "type": "text",
                "text": "Summary cached system.",
                "cache_control": { "type": "ephemeral" }
            }])
        {
            saw_synt_cache = true;
        }
    }
    assert!(saw_node_cache, "node prompt did not send cache_control");
    assert!(saw_synt_cache, "memory summary prompt did not send cache_control");
}

#[test]
fn unsupported_providers_refuse_cache_at_load() {
    let yml = r#"graph_spec: "1.0"
passport:
  adl:
    adl_spec: "0.3.0"
    name: t
    description: t
    version: "1.0.0"
    data_classification: { sensitivity: public }
    permissions: { network: { allowed_hosts: [127.0.0.1] } }
observability: { level: error }
verbose: { level: off }
models:
  - id: m
    provider: ollama
    model: m
    host: http://127.0.0.1:11434
    input: [text]
    output: [text]
resources:
  prompts:
    - id: p
      cache: true
      content:
        system: "S"
        user: "{{user_message}}"
graph:
  nodes:
    - id: n
      model: { id: m }
      resources: { prompt: p }
      message:
        input: { user_message: true }
        output: { assistant_message: true }
  edges:
    - start: n
"#;
    let errs = run::build(yml).err().expect("expected ollama to refuse cache: true");
    assert!(
        errs.0.iter().any(|e| e.rule == Rule::NotSupported),
        "expected not_supported: {errs}"
    );
}
