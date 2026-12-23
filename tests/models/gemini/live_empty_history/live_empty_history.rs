use super::*;

/// Live: a history with an empty `user` entry between two `assistant` entries produces two
/// consecutive `model_output` steps after the empty entry is omitted.
#[tokio::test]
#[ignore = "calls the real API with GEMINI_API_KEY"]
async fn live_empty_history() {
    let mut c = call("Reply with OK.");
    c.max_tokens = Some(100);
    c.history = vec![
        ChatEntry {
            role: Role::Assistant,
            content: "First assistant message.".into(),
        },
        ChatEntry {
            role: Role::User,
            content: String::new(),
        },
        ChatEntry {
            role: Role::Assistant,
            content: "Second assistant message.".into(),
        },
    ];
    let r = live("gemini-2.5-flash").invoke(&c).await;
    assert!(r.is_ok(), "the API refused consecutive model_output steps: {r:?}");
}
