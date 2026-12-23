use a_graph::{graph::to_mermaid, run};

#[test]
fn print_mermaid_renders_groups_react_and_judge() {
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
    - id: jp
      content:
        system: "Judge."
        user: "{{agent_message}}"
graph:
  nodes:
    - id: entry
      model: { id: m }
      message: { input: { user_message: true }, output: { node: true } }
    - id: b1
      model: { id: m }
      message: { input: { agent_message: true }, output: { node: true } }
    - id: b2
      model: { id: m }
      message: { input: { agent_message: true }, output: { node: true } }
    - id: merge
      model: { id: m }
      message: { input: { agent_message: true }, output: { node: true } }
    - id: gate
      validation-node:
        model: { id: m }
        resources: { prompt: jp }
        message: { input: { agent_message: true } }
        on_error: stop
        structured_output: api
    - id: final_n
      model: { id: m }
      message: { input: { agent_message: true }, output: { assistant_message: true } }
  edges:
    - parallel:
        - limit: 2
        - in: entry
        - fan:
            - next: b1
            - next: b2
        - out: merge
    - next: gate
    - end: final_n
"#;
    let program = run::build(yml).unwrap();
    let diagram = to_mermaid(&program.nodes, &program.edges);
    assert!(diagram.starts_with("flowchart TD\n"), "{diagram}");
    assert!(diagram.contains("parallel (limit 2)"), "{diagram}");
    assert!(diagram.contains("gate (judge)"), "{diagram}");
    assert!(diagram.contains("final_n"), "{diagram}");
}
