use super::*;

/// An empty assistant answer in `schema_prompt` corrections is skipped: the Interactions API rejects
/// a text item with empty text (`400 invalid_request`), while accepting consecutive `user_input` steps.
#[tokio::test]
async fn empty_correction() {
    let mut c = call("q");
    c.corrections = vec![
        ChatEntry {
            role: Role::Assistant,
            content: String::new(),
        },
        ChatEntry {
            role: Role::User,
            content: "answer with JSON".into(),
        },
    ];
    let (_, req) = one_call(c, Resp::ok(text_answer("{}"))).await;
    let sent = body(&req)["input"].as_array().unwrap().clone();
    assert_eq!(
        sent,
        vec![
            json!({ "type": "user_input", "content": [{ "type": "text", "text": "q" }] }),
            json!({ "type": "user_input", "content": [{ "type": "text", "text": "answer with JSON" }] }),
        ],
        "{sent:?}"
    );
}
