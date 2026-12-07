//! 真实回环HTTP区分传输、SSE协议及正常完成；哨兵验证最终诊断脱敏
use std::{
    io::{Read, Write},
    net::TcpListener,
    process::Command,
};
/// extra_length 模拟声明长度大于实际正文；不修改任何给定SSE字节
fn run(body: &str, extra_length: usize) -> Vec<serde_json::Value> {
    let success = body.contains("[DONE]");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let body = body.as_bytes().to_vec();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut request = vec![];
        let mut block = [0; 8192];
        loop {
            let count = socket.read(&mut block).unwrap();
            assert!(count > 0);
            request.extend_from_slice(&block[..count]);
            if let Some(end) =
                request.windows(4).position(|bytes| bytes == b"\r\n\r\n")
            {
                let header = String::from_utf8_lossy(&request[..end]);
                let length = header
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|value| {
                                value.trim().parse::<usize>().ok()
                            })
                    })
                    .unwrap_or(0);
                if request.len() >= end + 4 + length {
                    break;
                }
            }
        }
        let header = format!(
            concat!(
                "HTTP/1.1 200 OK\r\n",
                "Content-Type: text/event-stream\r\n",
                "Content-Length: {}\r\n",
                "X-Request-Id: PRIVATE_HEADER_SENTINEL\r\n",
                "Connection: close\r\n\r\n"
            ),
            body.len() + extra_length
        );
        socket.write_all(header.as_bytes()).unwrap();
        socket.write_all(&body).unwrap();
        socket.flush().unwrap();
    });
    let directory = tempfile::tempdir().unwrap();
    let logs = directory.path().join("logs");
    let config = directory.path().join("config.json");
    let configuration = serde_json::json!({
        "roles": [
            {
                "name": "reader",
                "system_prompt": "PRIVATE_SYSTEM_SENTINEL",
                "tools": []
            }
        ],
        "providers": [
            {
                "name": "local",
                "adapter": "openai-chat-completions",
                "endpoint": format!("http://{address}/PRIVATE_URL_SENTINEL"),
                "api_key_env": "TRANSPORT_TEST_KEY",
                "models": [
                    {
                        "name": "test",
                        "model": "local-test",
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
        .args([
            "--memory",
            "--headless",
            "--log-level",
            "debug",
            "--prompt",
            "PRIVATE_PROMPT_SENTINEL",
            "--config",
        ])
        .arg(&config)
        .arg("--workspace")
        .arg(directory.path())
        .arg("--log-dir")
        .arg(&logs)
        .env("TRANSPORT_TEST_KEY", "PRIVATE_CREDENTIAL_SENTINEL")
        .output()
        .unwrap();
    server.join().unwrap();
    assert_eq!(
        output.status.success(),
        success,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = std::fs::read_to_string(logs.join("diagnostic.jsonl")).unwrap();
    for sentinel in [
        "PRIVATE_URL_SENTINEL",
        "PRIVATE_HEADER_SENTINEL",
        "PRIVATE_SYSTEM_SENTINEL",
        "PRIVATE_PROMPT_SENTINEL",
        "PRIVATE_CREDENTIAL_SENTINEL",
        "PRIVATE_BODY_SENTINEL",
        "TRANSPORT_TEST_KEY",
    ] {
        assert!(!text.contains(sentinel), "日志泄露：{sentinel}");
    }
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
#[test]
fn truncated_http_body_records_safe_source_chain_progress_and_run_identity() {
    let events = run(
        "data: {\"choices\":[{\"delta\":{\"content\":\"PRIVATE_BODY_SENTINEL\"}}]}\n\n",
        100,
    );
    let failure = events
        .iter()
        .find(|entry| entry["fields"]["event"] == "model_transport_error")
        .unwrap();
    let fields = &failure["fields"];
    assert_eq!(fields["phase"], "response_body");
    assert_eq!(fields["http_status"], 200);
    assert!(fields["received_bytes"].as_u64().unwrap() > 0);
    assert!(fields["chunks"].as_u64().unwrap() > 0);
    assert!(fields["source_depth"].as_u64().unwrap() > 0);
    assert!(
        fields["reason_chain"]
            .as_str()
            .unwrap()
            .contains("io_UnexpectedEof")
            || fields["reason_chain"]
                .as_str()
                .unwrap()
                .contains("incomplete_body"),
        "{failure}"
    );
    let spans = failure["spans"].as_array().unwrap();
    assert!(spans.iter().any(|span| span["name"] == "model_request"
        && span["request_id"].is_number()));
    assert!(
        spans
            .iter()
            .any(|span| span["name"] == "run" && span["run"].is_number())
    );
    assert!(
        events
            .iter()
            .any(|event| event["fields"]["event"] == "model_stream_stopped"
                && event["fields"]["completed"] == false)
    );
}
#[test]
fn clean_http_eof_without_done_is_distinct_from_a_transport_error() {
    let events = run(
        "data: {\"choices\":[{\"delta\":{\"content\":\"PRIVATE_BODY_SENTINEL\"}}]}\n\n",
        0,
    );
    assert!(
        !events
            .iter()
            .any(|event| event["fields"]["event"] == "model_transport_error")
    );
    assert!(events.iter().any(|event| event["fields"]["event"]
        == "model_stream_protocol_error"
        && event["fields"]["phase"] == "eof"
        && event["fields"]["error_kind"] == "missing_done"));
}
#[test]
fn invalid_sse_payload_logs_only_the_parser_stage() {
    let events = run("data: PRIVATE_BODY_SENTINEL\n\n", 0);
    assert!(events.iter().any(|event| event["fields"]["event"]
        == "model_stream_protocol_error"
        && event["fields"]["phase"] == "frame_payload"));
}
#[test]
fn complete_sse_stream_records_verified_completion_not_just_http_success() {
    let events = run(
        concat!(
            "data: {\"choices\":[{\"delta\":{",
            "\"content\":\"PRIVATE_BODY_SENTINEL\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        ),
        0,
    );
    assert!(
        events
            .iter()
            .any(|event| event["fields"]["event"] == "model_stream_stopped"
                && event["fields"]["completed"] == true)
    );
    assert!(
        !events
            .iter()
            .any(|event| event["fields"]["event"]
                == "model_stream_protocol_error")
    );
}
