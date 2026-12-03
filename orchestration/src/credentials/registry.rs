//! 容量与来源单元测试归model；此处保留旧业务HTTP的隔离进程验收。
#[cfg(test)]
mod tests {
    use super::super::*;

    #[test]
    fn credentials_registry_full_prevents_http_in_isolated_process() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "credentials::registry::tests::credentials_registry_full_http_helper",
                "--ignored",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[tokio::test]
    #[ignore = "由父用例隔离全局容量状态"]
    async fn credentials_registry_full_http_helper() {
        use crate::Model;
        let root = tempfile::tempdir().unwrap();
        let prefix = root.path().file_name().unwrap().to_string_lossy();
        for index in 0..256 {
            protect_source(Some(&CredentialSource::Literal(format!(
                "{prefix}-{index:04}"
            ))))
            .unwrap();
        }
        let listener =
            tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model = crate::test_model_support::HttpModel::new(
            &crate::HttpModelSettings {
                name: "full".into(),
                model: "local".into(),
                endpoint: format!(
                    "http://{}/test",
                    listener.local_addr().unwrap()
                ),
                api_key_env: None,
                api_key: Some(CredentialSource::Literal(format!(
                    "{prefix}-new-secret"
                ))),
                timeouts: crate::ModelTimeouts {
                    response_headers_ms: Some(100),
                    ..crate::ModelTimeouts::default()
                },
            },
        )
        .unwrap();
        let (sender, _receiver) = tokio::sync::mpsc::channel(4);
        let result = model
            .generate(
                crate::ModelRequest {
                    audit: None,
                    thinking: None,
                    cache_key: None,
                    messages: vec![],
                    tools: vec![],
                    output_limit: None,
                },
                sender,
                CancellationToken::new(),
            )
            .await;
        assert_eq!(result, Err(failure(CredentialFailure::RegistryFull)));
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(20),
                listener.accept()
            )
            .await
            .is_err()
        );
        assert_eq!(redact(&format!("{prefix}-0000")), "[REDACTED]");
    }
}
