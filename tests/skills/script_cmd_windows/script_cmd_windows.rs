use crate::common::run_skills::*;

fn here() -> &'static std::path::Path {
    std::path::Path::new(file!()).parent().unwrap()
}

/// On Windows a `.cmd` script runs, and the model gets what it wrote.
#[tokio::test]
async fn script_cmd_windows() {
    let (p, _) = program(
        here(),
        "script_cmd_windows",
        model(run("pdf", "scripts/extract.cmd", &[]), false),
    )
    .await;
    let out = p.run("go").await.unwrap();
    assert_eq!(items(&out)[0].1, "R(extracting\r\n)");
}
