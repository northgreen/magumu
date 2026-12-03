//! 单次调用的中立身份与受管能力，本地取消token只用于合作式排空。
use crate::workspace::WorkspaceClient;
use crate::{
    Error, Result,
    capabilities::{Capabilities, Invocation, ProgressClient},
};
use composition_compat::{Data, portable::CallContext};
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct ToolContext {
    pub invocation: Invocation,
    pub capabilities: Capabilities,
    pub caller: CallContext,
    pub workspace: PathBuf,
    pub cancel: CancellationToken,
}
impl ToolContext {
    pub fn cancelled(&self) -> Result<()> {
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
    pub async fn resolve(&self, path: String, create: bool) -> Result<PathBuf> {
        self.cancelled()?;
        let path = WorkspaceClient::new(
            self.capabilities.workspace.object.clone(),
            self.caller.clone(),
        )?
        .resolve(path, create)
        .await??;
        Ok(path.try_into()?)
    }
    pub async fn progress(&self, text: String) -> Result<()> {
        ProgressClient::new(
            self.capabilities.progress.object.clone(),
            self.caller.clone(),
        )?
        .publish(text)
        .await??;
        Ok(())
    }
    pub fn output(value: serde_json::Value) -> Result<crate::ToolOutput> {
        Ok(crate::ToolOutput {
            value: Data::from_json(value)?,
            content: vec![],
        })
    }
}
