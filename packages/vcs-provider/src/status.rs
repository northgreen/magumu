//! Git/JJ 机器输出解析；空提交、进程故障和 dirty 保留独立语义。
use super::*;
impl ProcessRepository {
    pub(super) async fn read_status(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Status> {
        match self.kind {
            Kind::Git => self.git_status(cancel).await,
            Kind::Jujutsu => self.jj_status(cancel).await,
        }
    }
    async fn git_status(&self, cancel: &CancellationToken) -> Result<Status> {
        let references = run(
            &self.root,
            self.kind,
            ["rev-parse", "--verify", "--quiet", "HEAD"],
            cancel,
        )
        .await;
        let commit = match references {
            Ok(output) => Some(text(&output)?.trim().to_owned()),
            Err(Failure::Process { code: Some(1), .. }) => None,
            Err(error) => return Err(error),
        };
        let output = run(
            &self.root,
            self.kind,
            ["status", "--porcelain=v1", "-z", "--untracked-files=all"],
            cancel,
        )
        .await?;
        Ok(Status {
            root: self.root.clone().into(),
            kind: self.kind,
            commit,
            change: None,
            dirty: !output.is_empty(),
        })
    }
    async fn jj_status(&self, cancel: &CancellationToken) -> Result<Status> {
        let output = run(
            &self.root,
            self.kind,
            [
                "log",
                "--no-graph",
                "-r",
                "@",
                "-T",
                "commit_id ++ \"\\0\" ++ change_id ++ \"\\0\" ++ empty",
            ],
            cancel,
        )
        .await?;
        let (commit, change, dirty) = parse_jj(&output)?;
        Ok(Status {
            root: self.root.clone().into(),
            kind: self.kind,
            commit: Some(commit),
            change: Some(change),
            dirty,
        })
    }
}
fn parse_jj(output: &[u8]) -> Result<(String, String, bool)> {
    let parts: Vec<_> = text(output)?.split('\0').collect();
    if parts.len() != 3 {
        return Err(Failure::InvalidOutput);
    }
    let dirty = match parts[2] {
        "true" => false,
        "false" => true,
        _ => return Err(Failure::InvalidOutput),
    };
    Ok((parts[0].to_owned(), parts[1].to_owned(), dirty))
}
