use super::*;
use crate::test_model_support::{HttpModel, ResponsesModel};
use crate::{HttpModelSettings, Model, ModelRequest};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

pub(super) fn key(root: &tempfile::TempDir) -> String {
    format!(
        "credential-{}",
        root.path().file_name().unwrap().to_string_lossy()
    )
}
pub(super) fn source(
    root: &tempfile::TempDir,
    value: &str,
) -> CredentialSource {
    source_at(root.path(), value)
}
pub(super) fn source_at(
    root: &std::path::Path,
    value: &str,
) -> CredentialSource {
    CredentialSource::Command(CredentialCommand {
        argv: vec!["python3".into(), "-c".into(),
            "import pathlib,sys,time; p=pathlib.Path(sys.argv[1]); p.write_text(p.read_text()+'x' if p.exists() else 'x'); time.sleep(.03); print(sys.argv[2])".into(),
            root.join("count").to_string_lossy().into_owned(), value.into()],
        timeout_ms: 3000,
    })
}
#[tokio::test]
async fn credentials_lazy_singleflight_success_only_cache() {
    let root = tempfile::tempdir().unwrap();
    let value = key(&root);
    let source = source(&root, &value);
    let credentials = Credentials::new(None, Some(source.clone())).unwrap();
    assert!(!format!("{source:?}").contains(&value));
    assert!(!root.path().join("count").exists());
    let cancel = CancellationToken::new();
    let (left, right) =
        tokio::join!(credentials.get(&cancel), credentials.get(&cancel));
    assert_eq!(left.unwrap(), Some(value.clone()));
    assert_eq!(right.unwrap(), Some(value.clone()));
    credentials.get(&cancel).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(root.path().join("count")).unwrap(),
        "x"
    );
    let restarted = Credentials::new(None, Some(source)).unwrap();
    restarted.get(&cancel).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(root.path().join("count")).unwrap(),
        "xx"
    );
    assert_eq!(redact(&value), "[REDACTED]");
}
#[tokio::test]
async fn credentials_failed_commands_retry_and_hide_output() {
    let root = tempfile::tempdir().unwrap();
    let value = key(&root);
    let mut source = source(&root, &value);
    let CredentialSource::Command(command) = &mut source else {
        unreachable!()
    };
    command.argv[2]
        .push_str("; print(sys.argv[2],file=sys.stderr); sys.exit(9)");
    let credentials = Credentials::new(None, Some(source)).unwrap();
    for _ in 0..2 {
        let error = credentials
            .get(&CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(
            error,
            Error::Credential(
                magumu_model::credentials::CredentialFailure::Exit
            )
        );
        for text in [
            format!("{error:?}"),
            error.to_string(),
            serde_json::to_string(&error).unwrap(),
        ] {
            assert!(!text.contains(&value));
        }
    }
    assert_eq!(
        std::fs::read_to_string(root.path().join("count")).unwrap(),
        "xx"
    );
}
#[tokio::test]
async fn credentials_environment_is_lazy_and_frozen_after_success() {
    let root = tempfile::tempdir().unwrap();
    let variable = format!("MAGUMU_{}", key(&root).replace('-', "_"));
    let credentials = Credentials::new(Some(variable.clone()), None).unwrap();
    let cancel = CancellationToken::new();
    assert_eq!(
        credentials.get(&cancel).await.unwrap_err(),
        Error::Credential(
            magumu_model::credentials::CredentialFailure::MissingEnvironment
        )
    );
    let value = key(&root);
    // 独立随机变量仅由本测试写入，获取发生在同一个测试任务。
    // SAFETY: the variable name is unique to this test and no other thread
    // reads or writes it in this isolated test process.
    unsafe {
        std::env::set_var(&variable, &value);
    }
    assert_eq!(credentials.get(&cancel).await.unwrap(), Some(value.clone()));
    // SAFETY: same test-owned variable and thread boundary as the set above.
    unsafe {
        std::env::remove_var(&variable);
    }
    assert_eq!(credentials.get(&cancel).await.unwrap(), Some(value));
}
#[cfg(unix)]
fn ready_pids(root: &std::path::Path) -> Vec<u32> {
    std::fs::read_dir(root)
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name();
            let name = name.to_str().unwrap();
            let suffix = name.strip_prefix("ready-")?;
            let pid: u32 = std::fs::read_to_string(entry.path())
                .unwrap()
                .parse()
                .expect("已发布marker含完整PID");
            assert!(pid > 0);
            assert_eq!(suffix, pid.to_string());
            Some(pid)
        })
        .collect()
}

#[cfg(unix)]
#[tokio::test]
async fn credentials_cancel_timeout_reap_process_group() {
    for timeout in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("ready-");
        let source = CredentialSource::Command(CredentialCommand {
            argv: vec![
                "python3".into(),
                "-c".into(),
                concat!(
                    "import os,sys,time,pathlib; child=os.fork(); ",
                    "pid=str(os.getpid()); ",
                    "path=pathlib.Path(sys.argv[1]+pid); ",
                    "stage=path.with_name('.stage-'+pid); ",
                    "stage.write_text(pid); os.replace(stage,path); ",
                    "time.sleep(30)",
                )
                .into(),
                marker.to_string_lossy().into_owned(),
            ],
            timeout_ms: if timeout { 250 } else { 3000 },
        });
        let credentials = Credentials::new(None, Some(source)).unwrap();
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let (result, _) = tokio::join!(credentials.get(&cancel), async {
            if !timeout {
                tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    async {
                        loop {
                            if ready_pids(root.path()).len() == 2 {
                                break;
                            }
                            tokio::time::sleep(
                                std::time::Duration::from_millis(5),
                            )
                            .await;
                        }
                    },
                )
                .await
                .expect("凭据夹具未发布两个完整PID");
                stop.cancel();
            }
        });
        assert_eq!(
            result.unwrap_err(),
            if timeout {
                Error::Credential(
                    magumu_model::credentials::CredentialFailure::Timeout,
                )
            } else {
                Error::Cancelled
            }
        );
        let pids = ready_pids(root.path());
        assert_eq!(pids.len(), 2, "父子进程均发布后才核验真实终态");
        for pid in pids {
            // 组信号已发送后，内核仍须调度孙进程退出；等到实际终态。
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                loop {
                    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
                        // 退出期间打开成功也可能空读；仍等ENOENT或真实Z。
                        Ok(stat) if stat.is_empty() => {}
                        Ok(stat) => {
                            let (_, state) =
                                stat.rsplit_once(") ").unwrap_or_else(|| {
                                    panic!("子进程{pid}返回非法stat: {stat:?}")
                                });
                            if state.starts_with('Z') {
                                break;
                            }
                        }
                        // Linux在打开stat后进程消失时也可能返回ESRCH。
                        Err(error)
                            if error.kind() == std::io::ErrorKind::NotFound
                                || error.raw_os_error()
                                    == Some(
                                        nix::errno::Errno::ESRCH as i32,
                                    ) =>
                        {
                            break;
                        }
                        Err(error) => panic!("无法核验子进程{pid}：{error}"),
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap_or_else(|error| panic!("子进程{pid}未退出：{error}"));
        }
    }
}

fn provider() -> serde_json::Value {
    serde_json::json!({
        "name": "local", "adapter": crate::components::adapter::OPENAI,
        "endpoint": "http://127.0.0.1/test",
        "models": [{"name":"test", "model":"test", "context_length":8192}]
    })
}
#[test]
fn credentials_strict_config_schema_and_debug() {
    let root = tempfile::tempdir().unwrap();
    let value = key(&root);
    let mut valid = provider();
    valid["api_key"] = value.clone().into();
    let parsed: crate::ProviderConfig =
        serde_json::from_value(valid.clone()).unwrap();
    parsed.validate().unwrap();
    assert!(!format!("{parsed:?}").contains(&value));
    let schema =
        serde_json::to_value(schemars::schema_for!(crate::ProviderConfig))
            .unwrap();
    let schema = jsonschema::validator_for(&schema).unwrap();
    schema.validate(&valid).unwrap();
    valid["api_key_env"] = "CONFLICT".into();
    assert!(schema.validate(&valid).is_err());
    assert!(
        serde_json::from_value::<crate::ProviderConfig>(valid)
            .unwrap()
            .validate()
            .is_err()
    );
    for invalid in [
        serde_json::json!({"argv":[]}),
        serde_json::json!({"argv":["python3"],"timeout_ms":0}),
        serde_json::json!({"argv":["python3"],"extra":true}),
    ] {
        let mut value = provider();
        value["api_key"] = invalid;
        assert!(match serde_json::from_value::<crate::ProviderConfig>(
            value.clone()
        ) {
            Ok(provider) => provider.validate().is_err(),
            Err(_) => true,
        });
        assert!(schema.validate(&value).is_err());
    }
}

pub(super) async fn server(
    value: String,
    responses: bool,
    count: usize,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for _ in 0..count {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let mut bytes = [0; 4096];
                let size = socket.read(&mut bytes).await.unwrap();
                assert!(size > 0);
                request.extend_from_slice(&bytes[..size]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            assert!(
                String::from_utf8_lossy(&request)
                    .contains(&format!("Bearer {value}"))
            );
            let body = if responses {
                "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n"
            } else {
                "data: [DONE]\n\n"
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    });
    (format!("http://{address}/test"), server)
}
pub(super) async fn generate(model: &dyn Model) {
    let (events, mut receiver) = tokio::sync::mpsc::channel(16);
    let work = model.generate(
        ModelRequest {
            audit: None,
            thinking: None,
            cache_key: None,
            messages: vec![crate::Message::text("user", "hello")],
            tools: vec![],
            output_limit: None,
        },
        events,
        CancellationToken::new(),
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), work)
        .await
        .unwrap()
        .unwrap();
    assert!(receiver.recv().await.is_some());
}
#[tokio::test]
async fn credentials_http_chat_responses_lazy_reuse_and_reopen() {
    for responses in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let value = key(&root);
        let (endpoint, task) = server(value.clone(), responses, 3).await;
        let settings = HttpModelSettings {
            name: "local".into(),
            model: "test".into(),
            endpoint,
            api_key_env: None,
            api_key: Some(source(&root, &value)),
            timeouts: crate::ModelTimeouts::default(),
        };
        let open = || -> Box<dyn Model> {
            if responses {
                Box::new(ResponsesModel::new(&settings).unwrap())
            } else {
                Box::new(HttpModel::new(&settings).unwrap())
            }
        };
        let model = open();
        model.tokens("query");
        model
            .estimate(crate::TokenInput::Text("query".into()))
            .await
            .unwrap();
        assert!(!root.path().join("count").exists());
        tokio::join!(generate(&*model), generate(&*model));
        assert_eq!(
            std::fs::read_to_string(root.path().join("count")).unwrap(),
            "x"
        );
        generate(&*open()).await;
        assert_eq!(
            std::fs::read_to_string(root.path().join("count")).unwrap(),
            "x"
        );
        task.await.unwrap();
    }
}
