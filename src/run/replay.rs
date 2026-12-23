//! Replaying a single node in isolation from recorded `model.call` / `model.error` entries
//! in a previous JSONL run log.

use serde_json::{Value, json};

use super::Program;
use crate::error::{Error, Path, Phase, Rule};
use crate::models::ModelInvocation;

/// One recorded `(system_prompt, prompt)` pair extracted from a JSONL log for a target node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedCall {
    pub system: String,
    pub prompt: String,
}

/// Extracts all non-redacted `(system_prompt, prompt)` pairs for `node` from a JSONL log string.
pub fn extract_recorded_calls(log_jsonl: &str, node: &str) -> Vec<RecordedCall> {
    let mut out = Vec::new();
    for line in log_jsonl.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v.get("node").and_then(Value::as_str) != Some(node) {
            continue;
        }
        let code = v.get("code").and_then(Value::as_str).unwrap_or_default();
        if code != "model.call" && code != "model.error" {
            continue;
        }
        if v.get("content_redacted").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let Some(prompt) = v.get("prompt").and_then(Value::as_str) else {
            continue;
        };
        let system = v
            .get("system_prompt")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        out.push(RecordedCall {
            system,
            prompt: prompt.to_string(),
        });
    }
    out
}

impl Program {
    /// Replays a single node `node_id` in isolation against all recorded inputs extracted from
    /// `log_jsonl`, using the node's model, parameters, and output schema from this graph.
    pub async fn replay_node(&self, node_id: &str, log_jsonl: &str) -> Result<Value, Error> {
        let fail = |rule: Rule, msg: String| Error::new(Phase::Execution, Path::node(node_id), rule, msg);
        let entity = self
            .nodes
            .entity(node_id)
            .ok_or_else(|| fail(Rule::UnknownRef, format!("there is no node `{node_id}` in this graph")))?;
        let model_comp = self
            .nodes
            .model()
            .get(entity)
            .ok_or_else(|| fail(Rule::UnknownRef, format!("node `{node_id}` has no model component")))?;
        let llm = self
            .models
            .get(&model_comp.id)
            .ok_or_else(|| fail(Rule::UnknownRef, format!("model `{}` was not built", model_comp.id)))?;

        let recorded = extract_recorded_calls(log_jsonl, node_id);
        if recorded.is_empty() {
            return Err(fail(
                Rule::BadValue,
                format!(
                    "no non-redacted model.call entries found for node `{node_id}` in the log (check data_classification)"
                ),
            ));
        }

        let schema = self
            .nodes
            .message()
            .get(entity)
            .and_then(|m| m.output.as_ref())
            .and_then(|o| o.schema.clone());

        let mut replays = Vec::with_capacity(recorded.len());
        for (index, rec) in recorded.into_iter().enumerate() {
            let call = ModelInvocation {
                system: rec.system,
                history: vec![],
                user: rec.prompt,
                media: vec![],
                tools: vec![],
                output_media: vec![],
                schema: schema.clone(),
                temperature: model_comp.temperature,
                top_p: model_comp.top_p,
                max_tokens: model_comp.max_tokens,
                reasoning: model_comp.reasoning,
                logprobs: None,
                tool_rounds: vec![],
                corrections: vec![],
            };
            let resp = self
                .invoke_model(node_id, &model_comp.id, llm, &call)
                .await
                .map_err(|e| fail(Rule::ModelFailed, e.to_string()).with_detail_if(e.said()))?;
            replays.push(json!({
                "index": index,
                "message": resp.message,
                "stop_reason": format!("{:?}", resp.stop_reason),
                "usage": {
                    "input_tokens": resp.info.usage.input_tokens,
                    "output_tokens": resp.info.usage.output_tokens,
                    "reasoning_tokens": resp.info.usage.reasoning_tokens,
                },
            }));
        }

        Ok(json!({
            "node": node_id,
            "model": model_comp.id,
            "replays": replays,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_matching_non_redacted_calls() {
        let log = concat!(
            r#"{"code":"model.call","node":"a","system_prompt":"sys1","prompt":"hello"}"#,
            "\n",
            r#"{"code":"model.call","node":"b","system_prompt":"other","prompt":"ignored"}"#,
            "\n",
            r#"{"code":"model.call","node":"a","content_redacted":true}"#,
            "\n",
            r#"{"code":"model.error","node":"a","system_prompt":"","prompt":"retry"}"#,
            "\n",
            "not json\n"
        );
        let calls = extract_recorded_calls(log, "a");
        assert_eq!(
            calls,
            vec![
                RecordedCall {
                    system: "sys1".into(),
                    prompt: "hello".into(),
                },
                RecordedCall {
                    system: String::new(),
                    prompt: "retry".into(),
                },
            ]
        );
    }
}
