//! Git提交是可重建档案，不创建Memory。命令参数独立，不经过shell。
use super::*;
use crate::config::retrieval::GitConfig;
use composition_compat::ComponentValue;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

/// 有界 Git 命令读取的派生档案，不自动提升为可信事实
#[derive(Clone, Debug, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.git_commit", version = 1)]
pub struct GitCommit {
    /// 完整提交对象 ID
    pub oid: String,
    /// 提交 Unix 秒时间
    pub timestamp: u64,
    /// 有界提交说明/变更档案文本
    pub text: String,
}
impl KnowledgeRuntime {
    /// 在独立异步任务摄取；SQLite发布仍在所属LocalSet，不把连接送入线程。
    pub async fn index_git(
        &self,
        root: &Path,
        config: &GitConfig,
        cancel: CancellationToken,
    ) -> Result<usize> {
        let commits = read_commits(root, config, cancel).await?;
        let mut count = 0;
        for commit in commits {
            let payload = serde_json::to_string(&commit)?;
            let source = knowledge::SourceRef {
                project: self.project.clone(),
                session: "git_commit".into(),
                message: commit.oid.clone(),
                part: None,
                call: None,
                revision: 1,
                digest: format!("{:x}", Sha256::digest(payload.as_bytes())),
            };
            let original = knowledge::Original {
                dependencies: vec![],
                search_text: commit.text,
                source,
                payload,
                owner: "repository:git_commit".into(),
                task: None,
            };
            match self.store.index_original(&original) {
                Ok(()) => {
                    self.register(original)?;
                    count += 1;
                }
                Err(knowledge::Error::DeletedSource) => continue,
                Err(error) => return Err(bridge(error)),
            }
        }
        Ok(count)
    }
}
async fn read_commits(
    root: &Path,
    config: &GitConfig,
    cancel: CancellationToken,
) -> Result<Vec<GitCommit>> {
    // stdout上限与总时限独立；kill_on_drop保证取消不遗留git进程。
    let mut child = tokio::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["--no-pager", "log", "--no-decorate", "--no-show-signature"])
        .arg(format!("--max-count={}", config.limit))
        .arg(format!("--before=@{}", config.before_unix_seconds))
        .args(["--format=%H%x00%ct%x00%B%x00", "HEAD", "--"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| {
            Error::Knowledge(knowledge::Error::Unsupported("Git不可用".into()))
        })?;
    let mut stdout = child.stdout.take().ok_or(Error::Interrupted)?;
    let work = async {
        let mut bytes = Vec::new();
        (&mut stdout)
            .take(4 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(Error::Protocol("git_commit输出超过4MiB".into()));
        }
        if !child.wait().await?.success() {
            return Err(Error::Knowledge(knowledge::Error::Unsupported(
                "非Git工作树或无HEAD".into(),
            )));
        }
        parse_commits(&bytes, config.limit)
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Error::Cancelled),
        result = tokio::time::timeout(std::time::Duration::from_millis(config.timeout_ms), work) => {
            result.map_err(|_| Error::Knowledge(knowledge::Error::Timeout {
                operation: "git_commit".into(), millis: config.timeout_ms,
            }))?
        }
    }
}
fn parse_commits(bytes: &[u8], limit: u32) -> Result<Vec<GitCommit>> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::Protocol("git_commit非UTF-8".into()))?;
    let fields: Vec<_> = text.split('\0').collect();
    let mut commits = BTreeMap::new();
    for fields in fields.chunks_exact(3) {
        let oid = fields[0].trim();
        if !matches!(oid.len(), 40 | 64)
            || !oid.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(Error::Protocol("git_commit OID无效".into()));
        }
        let timestamp = fields[1]
            .parse()
            .map_err(|_| Error::Protocol("git_commit时间无效".into()))?;
        commits.insert(
            oid.to_owned(),
            GitCommit {
                oid: oid.into(),
                timestamp,
                text: fields[2].into(),
            },
        );
    }
    if commits.len() > limit as usize {
        return Err(Error::Protocol("git_commit超出条数".into()));
    }
    Ok(commits.into_values().collect())
}
