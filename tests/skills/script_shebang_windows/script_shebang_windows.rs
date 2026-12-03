use crate::common::run_skills::*;

fn here() -> &'static std::path::Path {
    std::path::Path::new(file!()).parent().unwrap()
}

/// On Windows a script with a `#!` line is not started, and the model is told why.
#[tokio::test]
async fn script_shebang_windows() {
    let (p, _) = program(
        here(),
        "script_shebang_windows",
        model(run("pdf", "scripts/extract.sh", &[]), false),
    )
    .await;
    let out = p.run("go").await.unwrap();
    assert_eq!(
        items(&out)[0].1,
        "R(error: `extract.sh` cannot be run: Windows does not start a script by its `#!` line; write it as a `.exe`, `.bat` or `.cmd`)"
    );
}
