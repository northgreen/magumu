//! 权威适配保留真实core代次；共享协议不接触宿主目录。
use super::{ConfigurationReader, ConfigurationSnapshot, Entry};
use composition_compat::{
    ExportObject, LocalExecutor, LocalFuture, Result, active_context,
    portable::ServiceRef,
};
use composition_config::protocol::{BindingSource, ReaderSource};
use composition_core::ActivationOwner;
use std::rc::Rc;

pub(super) struct GrantedBinding {
    pub entry: Rc<Entry>,
    pub code: ActivationOwner,
    pub executor: LocalExecutor,
}
impl BindingSource for GrantedBinding {
    fn activate(&self) -> LocalFuture<Result<ServiceRef<ConfigurationReader>>> {
        let caller = active_context();
        let entry = self.entry.clone();
        let code = self.code.clone();
        let executor = self.executor.clone();
        Box::pin(async move {
            // 只接受受管调用的真实caller；不接受远端提供的owner字段。
            let caller = caller.ok_or_else(|| {
                composition_compat::Error::InvalidOperation(
                    "配置绑定缺少受管调用者".into(),
                )
            })?;
            let consumer = caller.core_owner();
            let _publisher = entry.owner.pin_live().await?;
            let _consumer = consumer.pin_live().await?;
            let reader = ConfigurationReader::new(GrantedReader {
                entry: entry.clone(),
                consumer,
            });
            let object = Rc::new(reader).export_owned(
                &executor,
                code,
                ConfigurationReader::interface_id(),
            )?;
            ServiceRef::new(object.into())
        })
    }
}
struct GrantedReader {
    entry: Rc<Entry>,
    consumer: ActivationOwner,
}
impl ReaderSource for GrantedReader {
    fn read(&self) -> LocalFuture<Result<ConfigurationSnapshot>> {
        let entry = self.entry.clone();
        let consumer = self.consumer.clone();
        let cleanup = active_context().is_some_and(|caller| {
            caller.is_cleanup() && caller.identity() == consumer.identity()
        });
        Box::pin(async move {
            // 原消费者的真实undo只能读取已冻结的旧值；它已被core标记退役，
            // 不能再要求pin_live。普通调用仍同时复核注册者与消费者代次。
            let _leases = if cleanup {
                None
            } else {
                Some((
                    entry.owner.pin_live().await?,
                    consumer.pin_live().await?,
                ))
            };
            Ok(ConfigurationSnapshot {
                definition: entry.definition.id.clone(),
                fingerprint: entry.compiled.fingerprint().into(),
                revision: entry.revision,
                value: entry.value.clone(),
            })
        })
    }
}
