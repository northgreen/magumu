//! 为持有单段Binder的装配方导出明确能力槽，不授予目录控制面。
use super::{
    ConfigurationBinder, ConfigurationBinderClient, ConfigurationReader,
};
use composition_compat::{
    ExportObject, GuestContext, InterfaceId, LocalExecutor, LocalFuture,
    Object, Result, active_context, portable::ServiceRef,
};
use composition_config::protocol::BindingSource;
use std::rc::Rc;

/// 将已授予的Binder发布到显式接口槽，供portable requires/Instantiate.services使用。
///
/// 本函数不注册目录、不接受配置段名称。调用方仍须通过Application.provide
/// 或组件导出安装返回的Object。relay始终沿原Binder调用，保留签发来源，
/// 不把安装Scope或relay代码owner当成消费owner。
pub fn export_binder_slot(
    binder: ServiceRef<ConfigurationBinder>,
    identity: InterfaceId,
    owner: GuestContext,
    executor: LocalExecutor,
) -> Result<Object> {
    Rc::new(ConfigurationBinder::new(Slot { binder })).export_owned(
        &executor,
        owner.core_owner(),
        identity,
    )
}
struct Slot {
    binder: ServiceRef<ConfigurationBinder>,
}
impl BindingSource for Slot {
    fn activate(&self) -> LocalFuture<Result<ServiceRef<ConfigurationReader>>> {
        let caller = active_context();
        let binder = self.binder.clone();
        Box::pin(async move {
            let caller = caller.ok_or_else(|| {
                composition_compat::Error::InvalidOperation(
                    "配置能力槽缺少受管调用者".into(),
                )
            })?;
            ConfigurationBinderClient::new(binder.object, caller)?
                .activate()
                .await
        })
    }
}
