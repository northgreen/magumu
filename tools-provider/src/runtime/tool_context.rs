//! 单次调用的中立身份与受管能力，本地取消token只用于合作式排空。
use crate::workspace::WorkspaceClient;
use crate::{
    Error, Result,
    capabilities::{Capabilities, Invocation, ProgressClient},
};
use composition_compat::{Data, portable::CallContext};
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

/// 单次工具调用的身份、工作区及宿主授予的能力集合。
/// 执行边缘在锁后复核授权和代次，并在取消后等待实现排空。
#[derive(Clone)]
pub struct ToolContext {
    /// 外围冻结的执行身份、调用身份、工具代次与参数。
    pub invocation: Invocation,
    /// 宿主授予的工作区、授权、记账、进度与控制能力。
    pub capabilities: Capabilities,
    /// 保留本次调用方身份及调用链的上下文；派生服务仍绑定提供者代码 owner。
    pub caller: CallContext,
    /// 从工作区能力取得的本机根路径快照。
    pub workspace: PathBuf,
    /// 执行边缘观察控制能力后触发的本地合作式取消信号。
    pub cancel: CancellationToken,
}
impl ToolContext {
    /// 检查本地取消信号；已触发时返回工具领域的 `Cancelled` 错误。
    pub fn cancelled(&self) -> Result<()> {
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
    /// 先检查取消，再通过受管工作区能力解析路径。
    /// `create` 仅允许目标末段缺失，路径边界由工作区实现裁决。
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
    /// 沿调用方上下文发布进度正文，执行与调用身份由外围能力实例绑定。
    pub async fn progress(&self, text: String) -> Result<()> {
        ProgressClient::new(
            self.capabilities.progress.object.clone(),
            self.caller.clone(),
        )?
        .publish(text)
        .await??;
        Ok(())
    }
    /// 将 JSON 转为中立机器数据，构造内容块为空的工具结果。
    /// Schema 与附件边界在目录执行边缘继续校验。
    pub fn output(value: serde_json::Value) -> Result<crate::ToolOutput> {
        Ok(crate::ToolOutput {
            value: Data::from_json(value)?,
            content: vec![],
        })
    }
}
