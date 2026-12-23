use super::*;

/// An empty entry in `call.history` (for example an empty assistant answer saved in a memory) is
/// omitted from `input`, because the Interactions API rejects an empty text item (`400`).
#[tokio::test]
async fn empty_history() {
    let mut c = call("follow up");
    c.history = vec![
        ChatEntry {
            role: Role::User,
            content: "first".into(),
        },
        ChatEntry {
            role: Role::Assistant,
            content: String::new(),
        },
        ChatEntry {
            role: Role::User,
            content: String::new(),
        },
        ChatEntry {
            role: Role::Assistant,
            content: "second".into(),
        },
    ];
    let (_, req) = one_call(c, Resp::ok(text_answer("ok"))).await;
    let sent = body(&req)["input"].as_array().unwrap().clone();
    assert_eq!(
        sent,
        vec![
            json!({ "type": "user_input", "content": [{ "type": "text", "text": "first" }] }),
            json!({ "type": "model_output", "content": [{ "type": "text", "text": "second" }] }),
            json!({ "type": "user_input", "content": [{ "type": "text", "text": "follow up" }] }),
        ],
        "{sent:?}"
    );
}
