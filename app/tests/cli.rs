use std::process::Command;
#[test]
fn configured_prompt_files_and_keys_execute_the_offline_headless_pipeline() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("proof.txt"), "observable").unwrap();
    std::fs::write(dir.path().join("prompt.md"), "只读检查工作区").unwrap();
    std::fs::write(dir.path().join("config.json"),serde_json::json!({"version":1,"roles":[{"name":"reader","system_prompt_file":"prompt.md","tools":["fs.list"]}],"models":[]}).to_string()).unwrap();
    std::fs::write(
        dir.path().join("keys.json"),
        r#"{"Ctrl+j":"newline","F10":"quit"}"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_next-agents"))
        .arg("--memory")
        .arg("--headless")
        .arg("--config")
        .arg(dir.path().join("config.json"))
        .arg("--keys")
        .arg(dir.path().join("keys.json"))
        .arg("--workspace")
        .arg(dir.path())
        .arg("--prompt")
        .arg("inspect files")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["state"], "AwaitingReview");
    assert!(result["result"].as_str().unwrap().contains("proof.txt"));
    assert!(!output.stdout.contains(&27));
}
#[test]
fn invalid_cli_and_nonterminal_tui_fail_cleanly() {
    for args in [
        vec!["--unknown"],
        vec!["--memory", "--journal", "unused.jsonl"],
        vec!["--memory"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_next-agents"))
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(!output.stdout.contains(&27));
        assert!(!std::path::Path::new("unused.jsonl").exists());
    }
}
