use super::*;
use a_graph::models::structured::CORRECTION;

/// Live: the API accepts the correction of an empty answer of `schema_prompt` when the empty
/// assistant turn is omitted.
#[tokio::test]
#[ignore = "calls the real API with GEMINI_API_KEY"]
async fn live_empty_answer() {
    let mut c = call("Give the temperature in Rome as JSON.");
    c.max_tokens = Some(100);
    c.corrections = vec![
        ChatEntry {
            role: Role::Assistant,
            content: String::new(),
        },
        ChatEntry {
            role: Role::User,
            content: CORRECTION.to_string(),
        },
    ];
    let r = live("gemini-3.5-flash-lite").invoke(&c).await;
    assert!(r.is_ok(), "the API refused the correction: {r:?}");
}
