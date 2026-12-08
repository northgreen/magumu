//! 真实子进程和回环HTTP验证诊断轮转、错误分类与敏感字段不落盘
#[path = "fixtures/scripted_model.rs"]
mod scripted_model;
use std::{
    io::{Read, Write},
    net::TcpListener,
    path::Path,
    process::Command,
};

fn entries(directory: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(directory.join("diagnostic.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
#[test]
fn headless_logs_are_structured_flushed_and_exclude_business_payloads() {
    let dir = tempfile::tempdir().unwrap();
    let model = scripted_model::ScriptedModel::start(dir.path());
    let logs = dir.path().join("logs");
    let workspace = dir.path().join("work");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(
        workspace.join("TOOL_RESULT_SENTINEL"),
        "PRIVATE_FILE_CONTENT",
    )
    .unwrap();
    let output = model
        .command()
        .args([
            "--memory",
            "--headless",
            "--restrict-project",
            "--log-level",
            "trace",
            "--prompt",
            "PROMPT_SENTINEL",
        ])
        .arg("--config")
        .arg(&model.config)
        .arg("--workspace")
        .arg(&workspace)
        .arg("--log-dir")
        .arg(&logs)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let feedback = format!(
        "项目：受限 · {}\n",
        workspace.canonicalize().unwrap().display()
    );
    assert_eq!(String::from_utf8(output.stderr).unwrap(), feedback);
    let turn: magumu_run_controller::ConversationTurn =
        serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        turn.execution.state,
        magumu_run_controller::TaskState::Completed
    );
    assert!(
        turn.execution
            .result
            .as_deref()
            .unwrap()
            .contains("TOOL_RESULT_SENTINEL")
    );
    let events = entries(&logs);
    let text = serde_json::to_string(&events).unwrap();
    for name in [
        "app_started",
        "run_started",
        "tool_completed",
        "run_completed",
        "shutdown_completed",
        "app_stopped",
    ] {
        assert!(
            events.iter().any(|e| e["fields"]["event"] == name),
            "missing {name}"
        );
    }
    for sentinel in [
        "PROMPT_SENTINEL",
        "TOOL_RESULT_SENTINEL",
        "PRIVATE_FILE_CONTENT",
    ] {
        assert!(!text.contains(sentinel), "leaked {sentinel}");
    }
    assert!(events.iter().all(|e| e.get("timestamp").is_some()
        && e.get("level").is_some()
        && e.get("target").is_some()));
    assert!(
        events
            .iter()
            .any(|e| e["fields"]["event"] == "tool_completed"
                && e["fields"]["run"].is_number()
                && e["fields"]["task"].is_number())
    );
}
#[test]
fn model_failure_logs_status_and_run_context_without_keys_or_error_body() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut bytes = Vec::new();
        let mut chunk = [0; 8192];
        loop {
            let n = socket.read(&mut chunk).unwrap();
            assert!(n > 0);
            bytes.extend_from_slice(&chunk[..n]);
            if let Some(end) = bytes.windows(4).position(|b| b == b"\r\n\r\n") {
                let header = String::from_utf8_lossy(&bytes[..end]);
                let length = header
                    .lines()
                    .find_map(|line| {
                        line.to_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|v| v.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                if bytes.len() >= end + 4 + length {
                    break;
                }
            }
        }
        let body = r#"{"error":{"message":"Rejected TEST_CREDENTIAL_SENTINEL ERROR_BODY_SENTINEL"}}"#;
        socket.write_all(format!("HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    let config = dir.path().join("config.json");
    let configuration = serde_json::json!({
        "roles": [
            {
                "name": "reader",
                "system_prompt": "SYSTEM_PROMPT_SENTINEL",
                "tools": []
            }
        ],
        "providers": [
            {
                "name": "local",
                "adapter": "openai-chat-completions",
                "endpoint": format!("http://{address}/v1/chat/completions"),
                "api_key_env": "LOGGING_TEST_API_KEY",
                "models": [
                    {
                        "name": "test",
                        "model": "test-model",
                        "context_length": 32768,
                        "max_output_tokens": 4096,
                        "output_limit": 4096
                    }
                ]
            }
        ]
    });
    std::fs::write(&config, configuration.to_string()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_magumu"))
        .args(["--memory", "--headless", "--prompt", "USER_PROMPT_SENTINEL"])
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path().join("config-home"))
        .env("XDG_STATE_HOME", dir.path().join("state-home"))
        .arg("--config")
        .arg(config)
        .arg("--workspace")
        .arg(dir.path())
        .arg("--log-dir")
        .arg(&logs)
        .env("LOGGING_TEST_API_KEY", "TEST_CREDENTIAL_SENTINEL")
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(!output.status.success());
    let events = entries(&logs);
    let text = serde_json::to_string(&events).unwrap();
    for sentinel in [
        "TEST_CREDENTIAL_SENTINEL",
        "ERROR_BODY_SENTINEL",
        "SYSTEM_PROMPT_SENTINEL",
        "USER_PROMPT_SENTINEL",
        "LOGGING_TEST_API_KEY",
    ] {
        assert!(!text.contains(sentinel), "leaked {sentinel}");
    }
    let failure = events
        .iter()
        .find(|e| e["fields"]["event"] == "model_request_failed")
        .unwrap();
    assert_eq!(failure["fields"]["http_status"], 400);
    assert_eq!(failure["fields"]["error_kind"], "ModelHttp");
    assert!(
        failure["spans"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "run" && s["run"].is_number())
    );
    assert!(events.iter().any(|e| e["fields"]["event"] == "app_failed"));
}
#[test]
fn concurrent_processes_share_complete_jsonl_events() {
    let dir = tempfile::tempdir().unwrap();
    let model = scripted_model::ScriptedModel::start(dir.path());
    let logs = dir.path().join("logs");
    let mut children = Vec::new();
    for _ in 0..4 {
        children.push(
            model
                .command()
                .args(["--memory", "--headless"])
                .arg("--config")
                .arg(&model.config)
                .arg("--workspace")
                .arg(dir.path())
                .arg("--log-dir")
                .arg(&logs)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        );
    }
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let events = entries(&logs);
    assert_eq!(
        events
            .iter()
            .filter(|e| e["fields"]["event"] == "app_stopped")
            .count(),
        4
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e["fields"]["event"] == "app_started")
            .count(),
        4
    );
}
#[test]
fn log_controls_and_invalid_paths_are_explicit() {
    let dir = tempfile::tempdir().unwrap();
    let model = scripted_model::ScriptedModel::start(dir.path());
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let output = model
        .command()
        .args(["--memory", "--headless", "--no-log"])
        .arg("--config")
        .arg(&model.config)
        .arg("--workspace")
        .arg(&work)
        .env("XDG_STATE_HOME", dir.path())
        .output()
        .unwrap();
    assert!(output.status.success());
    // --no-log关闭诊断文件；独立网络审计仍须持久化，不能随日志开关消失。
    let state = dir.path().join("magumu");
    assert!(!state.join("logs").exists());
    let audit = state.join("network-audit");
    assert!(audit.join("1.json").is_file());
    let record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(audit.join("1.json")).unwrap())
            .unwrap();
    assert_eq!(record["outcome"], "Completed");
    assert!(!audit.join("diagnostic.jsonl").exists());
    let quiet = dir.path().join("quiet");
    let output = model
        .command()
        .args(["--memory", "--headless", "--log-level", "warn"])
        .arg("--config")
        .arg(&model.config)
        .arg("--workspace")
        .arg(&work)
        .arg("--log-dir")
        .arg(&quiet)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(entries(&quiet).is_empty());
    for args in [
        vec!["--log-level", "invalid"],
        vec!["--no-log", "--log-dir", "unused"],
    ] {
        let output = model.command().args(args).output().unwrap();
        assert!(!output.status.success());
    }
    let blocked = dir.path().join("file-not-directory");
    std::fs::write(&blocked, "occupied").unwrap();
    let output = model
        .command()
        .args(["--memory", "--headless"])
        .arg("--log-dir")
        .arg(blocked)
        .output()
        .unwrap();
    assert!(!output.status.success());
}
