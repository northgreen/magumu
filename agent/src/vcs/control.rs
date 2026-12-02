//! VCS 的有界取消探针；避免跨 ABI 长等待 RPC 与外层调用互相等待排空。
use crate::{Application, Error, Result};
use composition_compat::{
    ExportObject, GuestContext, Object, component_interface,
    portable::CallContext,
};
use std::rc::Rc;
use tokio_util::sync::CancellationToken;

/// 调用者只授予取消状态读取，保留触发取消的本地所有权。
pub struct Probe {
    token: CancellationToken,
}
#[component_interface(
    namespace = "vcs",
    name = "cancellation",
    version = 1,
    portable
)]
impl Probe {
    /// 立即读取当前取消状态；每个 RPC 都能够独立排空。
    pub fn is_cancelled(&self) -> composition_compat::Result<bool> {
        Ok(self.token.is_cancelled())
    }
}
/// 导出调用级探针与唤醒 guard；token 留在调用者侧。
pub fn export(
    application: &Application,
    owner: GuestContext,
    parent: &CancellationToken,
) -> Result<(Object, crate::components::control::Cancellation)> {
    let token = parent.child_token();
    let guard = crate::components::control::Cancellation(token.clone());
    let object = Rc::new(Probe { token })
        .export(&application.executor(), owner)
        .map_err(|error| Error::Protocol(format!("VCS 取消探针：{error}")))?;
    Ok((object, guard))
}
/// 同源后端计时，跨 ABI 调用中仅保留最多十毫秒的计时回调。
pub async fn wait(
    control: ProbeClient,
    context: CallContext,
) -> composition_compat::Result<()> {
    loop {
        if control.is_cancelled().await? {
            return Ok(());
        }
        context.sleep(10).await?;
    }
}
