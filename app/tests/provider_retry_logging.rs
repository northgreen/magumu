//! 2026：真实额外 HTTP 尝试只记录固定分类，日志省略供应商正文和凭据
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    process::Command,
    time::Duration,
};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3))]

    #[test]
    fn retry_logs_keep_first_and_final_failure_without_sensitive_fields(
        attempts in 11u64..15,
    ) {
        check_retry_logs(attempts);
    }
}

fn check_retry_logs(attempts: u64) {
    // 准备：真实失败携带相同code和秘密哨兵，次数上限超过十次。
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for attempt in 1..=attempts {
            let status = if attempt == 1 { 409 } else { 503 };
            let (mut socket, _) = listener.accept().unwrap();
            consume_request(&mut socket);
            let body = json!({"error": {
                "code": "PRIVATE_VENDOR_CODE_SENTINEL",
                "message": "PRIVATE_BODY_SENTINEL PRIVATE_CREDENTIAL_SENTINEL"
            }})
            .to_string();
            let response = format!(
                "HTTP/1.1 {status} Busy\r\nRetry-After: 0\r\n\
                X-Request-Id: PRIVATE_HEADER_SENTINEL\r\n\
                Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).unwrap();
        }
        std::thread::sleep(Duration::from_millis(80));
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err(), "耗尽后出现了额外HTTP请求");
    });
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config.json");
    let logs = directory.path().join("logs");
    let configuration = json!({
        "roles": [{
            "name": "reader",
            "system_prompt": "PRIVATE_SYSTEM_SENTINEL",
            "tools": []
        }],
        "providers": [{
            "name": "local",
            "adapter": "openai-chat-completions",
            "endpoint": format!("http://{address}/PRIVATE_URL_SENTINEL"),
            "api_key_env": "RETRY_TEST_KEY",
            "retry": {"rules": [{
                "id": "busy",
                "code": ["PRIVATE_VENDOR_CODE_SENTINEL"],
                "max_attempts": attempts
            }]},
            "models": [{
                "name": "test",
                "model": "local",
                "context_length": 32000,
                "max_output_tokens": 4096
            }]
        }]
    });
    std::fs::write(&config, configuration.to_string()).unwrap();
    // 触发：完整应用使用独立配置、日志目录和子进程专属测试凭据。
    let output = Command::new(env!("CARGO_BIN_EXE_magumu"))
        .args([
            "--memory",
            "--headless",
            "--log-level",
            "debug",
            "--prompt",
            "PRIVATE_PROMPT_SENTINEL",
            "--config",
        ])
        .arg(config)
        .arg("--workspace")
        .arg(directory.path())
        .arg("--log-dir")
        .arg(&logs)
        .env("RETRY_TEST_KEY", "PRIVATE_CREDENTIAL_SENTINEL")
        .output()
        .unwrap();
    assert!(!output.status.success());
    server.join().unwrap();
    // 断言：真实诊断事件保留首错和末错身份，任何敏感值均未进入日志。
    let text = std::fs::read_to_string(logs.join("diagnostic.jsonl")).unwrap();
    for secret in [
        "PRIVATE_VENDOR_CODE_SENTINEL",
        "PRIVATE_BODY_SENTINEL",
        "PRIVATE_CREDENTIAL_SENTINEL",
        "PRIVATE_HEADER_SENTINEL",
        "PRIVATE_URL_SENTINEL",
        "PRIVATE_PROMPT_SENTINEL",
        "PRIVATE_SYSTEM_SENTINEL",
        "RETRY_TEST_KEY",
    ] {
        assert!(!text.contains(secret), "诊断泄露：{secret}");
    }
    let events: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let failures: Vec<_> = events
        .iter()
        .filter(|e| e["fields"]["event"] == "provider_attempt_failed")
        .map(|e| &e["fields"])
        .collect();
    assert_eq!(failures.len() as u64, attempts);
    assert_eq!(failures[0]["http_status"], 409);
    let last = failures.last().unwrap();
    assert_eq!(last["http_status"], 503);
    assert_eq!(last["first_http_status"], 409);
    assert_eq!(last["first_error_kind"], "ModelHttp");
    assert_eq!(last["attempt"], attempts);
    let retry: Vec<_> = events
        .iter()
        .filter(|e| e["fields"]["event"] == "provider_retry_scheduled")
        .collect();
    assert_eq!(retry.len() as u64, attempts - 1);
    assert_eq!(retry[0]["fields"]["rule_id"], "busy");
    assert_eq!(retry[0]["fields"]["attempt"], 1);
}

fn consume_request(socket: &mut TcpStream) {
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut bytes = vec![];
    loop {
        let mut block = [0; 4096];
        let count = socket.read(&mut block).unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&block[..count]);
        if let Some(end) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
            let header = String::from_utf8_lossy(&bytes[..end]);
            let length: usize = header
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse().unwrap())
                })
                .unwrap();
            if bytes.len() >= end + 4 + length {
                return;
            }
        }
    }
}
