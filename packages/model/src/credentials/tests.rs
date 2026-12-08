use super::*;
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
        argv: vec![
            "python3".into(),
            "-c".into(),
            concat!(
                "import pathlib,sys,time; p=pathlib.Path(sys.argv[1]); ",
                "p.write_text(p.read_text()+'x' if p.exists() else 'x'); ",
                "time.sleep(.03); print(sys.argv[2])",
            )
            .into(),
            root.join("count").to_string_lossy().into_owned(),
            value.into(),
        ],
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
        assert_eq!(error, Error::Credential(CredentialFailure::Exit));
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
        Error::Credential(CredentialFailure::MissingEnvironment)
    );
    let value = key(&root);
    // 独立随机变量仅由本测试写入，获取发生在同一个测试任务。
    // SAFETY: 随机变量名由当前测试任务独占。
    unsafe {
        std::env::set_var(&variable, &value);
    }
    assert_eq!(credentials.get(&cancel).await.unwrap(), Some(value.clone()));
    // SAFETY: 沿用当前任务独占的随机环境变量。
    unsafe {
        std::env::remove_var(&variable);
    }
    assert_eq!(credentials.get(&cancel).await.unwrap(), Some(value));
}
#[cfg(unix)]
#[tokio::test]
async fn credentials_cancel_timeout_reap_process_group() {
    for timeout in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("pid");
        let source =
            CredentialSource::Command(CredentialCommand {
                argv: vec!["python3".into(), "-c".into(),
                concat!(
                    "import os,sys,time,pathlib; child=os.fork(); ",
                    "pathlib.Path(sys.argv[1]+str(os.getpid())).write_text(",
                    "str(os.getpid())); time.sleep(30)",
                ).into(),
                marker.to_string_lossy().into_owned()],
                timeout_ms: if timeout { 250 } else { 3000 },
            });
        let credentials = Credentials::new(None, Some(source)).unwrap();
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let (result, _) = tokio::join!(credentials.get(&cancel), async {
            if !timeout {
                loop {
                    if std::fs::read_dir(root.path()).unwrap().count() >= 2 {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5))
                        .await;
                }
                stop.cancel();
            }
        });
        assert_eq!(
            result.unwrap_err(),
            if timeout {
                Error::Credential(CredentialFailure::Timeout)
            } else {
                Error::Cancelled
            }
        );
        for entry in std::fs::read_dir(root.path()).unwrap() {
            let pid = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            // 组信号已发送后，内核仍须调度孙进程退出；等到实际终态。
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                loop {
                    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
                        Ok(stat) => {
                            let (_, state) = stat.rsplit_once(") ").unwrap();
                            if state.starts_with('Z') {
                                break;
                            }
                        }
                        Err(error)
                            if error.kind() == std::io::ErrorKind::NotFound =>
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
