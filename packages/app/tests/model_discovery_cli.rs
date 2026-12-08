//! 真实 CLI 显式联网、认证引用、跨源拒绝和旧候选缓存验收。
use serde_json::json;
use std::{
    io::{Read, Write},
    net::TcpListener,
    path::Path,
    process::{Command, Output},
};

fn run(config: &Path, cache: &Path, action: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_magumu"))
        .args(["models", action, "--provider", "local", "--config"])
        .arg(config)
        .arg("--cache")
        .arg(cache)
        .arg("--no-log")
        .env("DISCOVERY_CLI_TEST_KEY", "PRIVATE_TEST_TOKEN")
        .output()
        .unwrap()
}
fn reply(
    listener: TcpListener,
    status: u16,
    body: String,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    assert!(std::time::Instant::now() < deadline, "CLI未连接");
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(error) => panic!("{error}"),
            }
        };
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            assert_eq!(stream.read(&mut byte).unwrap(), 1);
            request.push(byte[0]);
        }
        let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
        assert!(
            request.starts_with("get /explicit-list?private_url_sentinel ")
        );
        assert!(
            request.contains("authorization: bearer private_test_token\r\n")
        );
        stream.write_all(format!(
            "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        ).as_bytes()).unwrap();
    })
}
#[test]
fn cli_list_is_offline_and_refresh_keeps_old_candidates_on_failure() {
    let temporary = tempfile::tempdir().unwrap();
    let config = temporary.path().join("config.json");
    let cache = temporary.path().join("cache");
    let reservation = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reservation.local_addr().unwrap();
    drop(reservation);
    std::fs::write(
        &config,
        json!({"roles":[{"name":"reader","system_prompt":"test","tools":[]}],
        "providers":[{
            "name":"local", "adapter":"openai-chat-completions",
            "endpoint":format!("http://{address}/do-not-generate"),
            "api_key_env":"DISCOVERY_CLI_TEST_KEY",
            "discovery":{"endpoint":format!("http://{address}/explicit-list?PRIVATE_URL_SENTINEL")},
            "models":[]
        }]})
        .to_string(),
    )
    .unwrap();
    let offline = run(&config, &cache, "list");
    assert!(
        offline.status.success(),
        "{}",
        String::from_utf8_lossy(&offline.stderr)
    );
    assert!(String::from_utf8_lossy(&offline.stdout).contains("尚无缓存"));
    let server = reply(
        TcpListener::bind(address).unwrap(),
        200,
        json!({"data":[{"id":"org/candidate"}]}).to_string(),
    );
    let refreshed = run(&config, &cache, "discover");
    server.join().unwrap();
    assert!(
        refreshed.status.success(),
        "{}",
        String::from_utf8_lossy(&refreshed.stderr)
    );
    let text = String::from_utf8_lossy(&refreshed.stdout);
    assert!(text.contains("org/candidate [待配置]"));
    let files: Vec<_> = std::fs::read_dir(&cache)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    let before = std::fs::read(&files[0]).unwrap();
    assert!(!String::from_utf8_lossy(&before).contains("PRIVATE_URL_SENTINEL"));
    let server = reply(
        TcpListener::bind(address).unwrap(),
        401,
        "PRIVATE_RESPONSE_SENTINEL".into(),
    );
    let failed = run(&config, &cache, "discover");
    server.join().unwrap();
    assert!(!failed.status.success());
    let error = String::from_utf8_lossy(&failed.stderr);
    for secret in [
        "PRIVATE_TEST_TOKEN",
        "PRIVATE_URL_SENTINEL",
        "PRIVATE_RESPONSE_SENTINEL",
    ] {
        assert!(!error.contains(secret));
    }
    assert_eq!(before, std::fs::read(&files[0]).unwrap());
    let cached = run(&config, &cache, "list");
    assert!(cached.status.success());
    assert!(String::from_utf8_lossy(&cached.stdout).contains("旧缓存"));
    assert!(String::from_utf8_lossy(&cached.stdout).contains("org/candidate"));
    let foreign = TcpListener::bind("127.0.0.1:0").unwrap();
    foreign.set_nonblocking(true).unwrap();
    let server = reply(
        TcpListener::bind(address).unwrap(),
        200,
        json!({"data":[],"next_page":format!("http://{}/foreign", foreign.local_addr().unwrap())})
            .to_string(),
    );
    let rejected = run(&config, &cache, "discover");
    server.join().unwrap();
    assert!(!rejected.status.success());
    assert!(
        foreign.accept().is_err(),
        "不得连接跨源分页，更不能携带认证"
    );
    assert_eq!(before, std::fs::read(&files[0]).unwrap());
}
