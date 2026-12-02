//! 固定预算的进程内登记：保留迟到反射保护，预算耗尽时拒绝新来源。
use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex as BlockingMutex};

const MAX_SECRETS: usize = 256;
const MAX_SECRET_BYTES: usize = 1024 * 1024;
const MAX_SOURCES: usize = 256;
const MAX_SOURCE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
struct Secrets {
    values: Vec<String>,
    bytes: usize,
}
impl Secrets {
    fn register(&mut self, value: &str) -> Result<()> {
        if self.values.iter().any(|known| known == value) {
            return Ok(());
        }
        if self.values.len() >= MAX_SECRETS
            || value.len() > MAX_SECRET_BYTES.saturating_sub(self.bytes)
        {
            return Err(failure(CredentialFailure::RegistryFull));
        }
        self.bytes += value.len();
        self.values.push(value.to_owned());
        self.values
            .sort_by_key(|value| std::cmp::Reverse(value.len()));
        Ok(())
    }
    fn redact(&self, text: &str) -> String {
        self.values
            .iter()
            .fold(text.to_owned(), |text, key| text.replace(key, "[REDACTED]"))
    }
}
static SECRETS: LazyLock<RwLock<Secrets>> =
    LazyLock::new(|| RwLock::new(Secrets::default()));
pub(super) fn register(value: &str) -> Result<()> {
    SECRETS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .register(value)
}
pub(super) fn redact(text: &str) -> String {
    SECRETS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .redact(text)
}

#[derive(Default)]
struct Sources {
    values: BTreeMap<[u8; 32], Credentials>,
    bytes: usize,
}
impl Sources {
    fn bind(
        &mut self,
        key: [u8; 32],
        bytes: usize,
        value: Credentials,
    ) -> Result<Credentials> {
        if let Some(known) = self.values.get(&key) {
            return Ok(known.clone());
        }
        if self.values.len() >= MAX_SOURCES
            || bytes > MAX_SOURCE_BYTES.saturating_sub(self.bytes)
        {
            return Err(failure(CredentialFailure::RegistryFull));
        }
        self.bytes += bytes;
        self.values.insert(key, value.clone());
        Ok(value)
    }
}
static SOURCES: LazyLock<BlockingMutex<Sources>> =
    LazyLock::new(|| BlockingMutex::new(Sources::default()));

/// 所有真实HTTP边缘按Provider连接和完整来源共享一次获取。
/// 成功缓存随进程结束释放；旧来源保留在固定总预算内。
pub(super) fn shared(
    provider: &str,
    endpoint: &str,
    env: Option<String>,
    source: Option<CredentialSource>,
) -> Result<Credentials> {
    let credentials = Credentials::new(env, source)?;
    if credentials.env.is_none() && credentials.source.is_none() {
        return Ok(credentials);
    }
    let (key, bytes) = identity(provider, endpoint, &credentials);
    let mut sources = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
    sources.bind(key, bytes, credentials)
}
fn identity(
    provider: &str,
    endpoint: &str,
    credentials: &Credentials,
) -> ([u8; 32], usize) {
    let mut hash = Sha256::new();
    let mut bytes = 0;
    let mut part = |value: &[u8]| {
        bytes += value.len();
        hash.update((value.len() as u64).to_le_bytes());
        hash.update(value);
    };
    part(provider.as_bytes());
    part(endpoint.as_bytes());
    match (&credentials.env, &credentials.source) {
        (Some(env), _) => {
            part(b"environment");
            part(env.as_bytes());
        }
        (_, Some(CredentialSource::Literal(value))) => {
            part(b"literal");
            part(value.as_bytes());
        }
        (_, Some(CredentialSource::Command(command))) => {
            part(b"command");
            part(&command.timeout_ms.to_le_bytes());
            for arg in &command.argv {
                part(arg.as_bytes());
            }
        }
        _ => part(b"anonymous"),
    }
    (hash.finalize().into(), bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_registry_entry_limit_preserves_late_redaction() {
        let mut secrets = Secrets::default();
        let root = tempfile::tempdir().unwrap();
        let prefix = root.path().file_name().unwrap().to_string_lossy();
        for index in 0..MAX_SECRETS {
            secrets.register(&format!("{prefix}-{index:04}")).unwrap();
        }
        let before = secrets.bytes;
        let old = format!("{prefix}-0000");
        assert_eq!(
            secrets.register(&format!("{prefix}-overflow")),
            Err(failure(CredentialFailure::RegistryFull))
        );
        secrets.register(&old).unwrap();
        assert_eq!(secrets.values.len(), MAX_SECRETS);
        assert_eq!(secrets.bytes, before);
        assert_eq!(secrets.redact(&old), "[REDACTED]");
    }
    #[test]
    fn credentials_registry_byte_limit_preserves_longest_first() {
        let mut secrets = Secrets::default();
        for index in 0..(MAX_SECRET_BYTES / 16384) {
            let value = format!("{index:04}{}", "x".repeat(16380));
            secrets.register(&value).unwrap();
        }
        assert_eq!(secrets.bytes, MAX_SECRET_BYTES);
        assert_eq!(
            secrets.register("overflow"),
            Err(failure(CredentialFailure::RegistryFull))
        );
        assert_eq!(
            secrets.redact(&format!("0000{}", "x".repeat(16380))),
            "[REDACTED]"
        );
        let mut overlap = Secrets::default();
        overlap.register("short-key").unwrap();
        overlap.register("short-key-and-long-tail").unwrap();
        assert_eq!(
            overlap.redact("short-key-and-long-tail short-key"),
            "[REDACTED] [REDACTED]"
        );
    }

    #[test]
    fn credentials_source_registry_is_bounded_and_keeps_existing_bindings() {
        let mut sources = Sources::default();
        for index in 0..MAX_SOURCES {
            let credentials = Credentials::new(
                None,
                Some(CredentialSource::Literal(format!("key-{index}"))),
            )
            .unwrap();
            let (key, bytes) =
                identity("provider", "http://local", &credentials);
            sources.bind(key, bytes, credentials).unwrap();
        }
        let existing = Credentials::new(
            None,
            Some(CredentialSource::Literal("key-0".into())),
        )
        .unwrap();
        let (key, bytes) = identity("provider", "http://local", &existing);
        let before = sources.bytes;
        sources.bind(key, bytes, existing).unwrap();
        assert_eq!(sources.bytes, before);
        let new = Credentials::new(
            None,
            Some(CredentialSource::Literal("new-key".into())),
        )
        .unwrap();
        let (key, bytes) = identity("provider", "http://local", &new);
        assert!(matches!(
            sources.bind(key, bytes, new),
            Err(Error::Credential(CredentialFailure::RegistryFull))
        ));

        let mut bytes_limited = Sources::default();
        for index in 0..MAX_SOURCES {
            let declaration = CredentialSource::Command(CredentialCommand {
                argv: vec![format!("program-{index}"), "argument".repeat(4096)],
                timeout_ms: 1000,
            });
            let credentials =
                Credentials::new(None, Some(declaration)).unwrap();
            let (key, bytes) =
                identity("provider", "http://local", &credentials);
            if let Err(error) = bytes_limited.bind(key, bytes, credentials) {
                assert_eq!(error, failure(CredentialFailure::RegistryFull));
                assert!(bytes_limited.values.len() < MAX_SOURCES);
                assert!(bytes_limited.bytes <= MAX_SOURCE_BYTES);
                return;
            }
        }
        panic!("来源总字节预算应先于条目预算耗尽");
    }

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
        for index in 0..MAX_SECRETS {
            register(&format!("{prefix}-{index:04}")).unwrap();
        }
        let listener =
            tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model = crate::HttpModel::new(&crate::HttpModelSettings {
            name: "full".into(),
            model: "local".into(),
            endpoint: format!("http://{}/test", listener.local_addr().unwrap()),
            api_key_env: None,
            api_key: Some(CredentialSource::Literal(format!(
                "{prefix}-new-secret"
            ))),
            timeouts: crate::ModelTimeouts {
                response_headers_ms: Some(100),
                ..crate::ModelTimeouts::default()
            },
        })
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
