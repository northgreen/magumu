//! Business-owned cancellation token projected into the tool VCS probe contract.
use crate::{Application, Error, Result};
use composition_compat::{
    ExportObject, GuestContext, Object, portable::CallContext,
};
pub(crate) use magumu_tools_provider::vcs::control::{Probe, ProbeClient};
use std::rc::Rc;
use tokio_util::sync::CancellationToken;

/// 将业务取消的子 token 导出为 owner 名下的受管 VCS 探针。
/// 返回的取消守卫由调用方持有，释放时唤醒探针等待以便排空作用域。
pub fn export(
    application: &Application,
    owner: GuestContext,
    parent: &CancellationToken,
) -> Result<(Object, crate::components::control::Cancellation)> {
    let token = parent.child_token();
    let guard = crate::components::control::Cancellation(token.clone());
    let object = Rc::new(Probe(Rc::new(move || Ok(token.is_cancelled()))))
        .export(&application.executor(), owner)
        .map_err(|error| Error::Protocol(format!("VCS 取消探针：{error}")))?;
    Ok((object, guard))
}
/// 每 10 毫秒经受管探针查询取消状态，取消后结束，调用错误原样返回。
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
