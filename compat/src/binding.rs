//! 同一受检绑定同时产生依赖声明与激活解析；不会从调用者目录自动猜测服务
use crate::{Contract, GuestContext, InterfaceId, Object, Result};
use std::marker::PhantomData;

/// 接口宏为客户端实现；业务不再重复填写接口名和new_at
pub trait ClientBinding: Sized + 'static {
    fn interface_id() -> InterfaceId;
    fn contract_at(interface: InterfaceId) -> Contract;
    fn bind(object: Object, context: GuestContext, interface: InterfaceId) -> Result<Self>;
}

pub struct Dependency<T: ClientBinding> {
    contract: Contract,
    marker: PhantomData<fn() -> T>,
}
impl<T: ClientBinding> Clone for Dependency<T> {
    fn clone(&self) -> Self {
        Self {
            contract: self.contract.clone(),
            marker: PhantomData,
        }
    }
}
impl<T: ClientBinding> Dependency<T> {
    pub fn new() -> Result<Self> {
        Self::at(T::interface_id())
    }
    pub fn at(interface: InterfaceId) -> Result<Self> {
        let contract = T::contract_at(interface);
        contract.validate()?;
        Ok(Self {
            contract,
            marker: PhantomData,
        })
    }
    pub fn contract(&self) -> &Contract {
        &self.contract
    }
    pub async fn resolve(&self, owner: &GuestContext) -> Result<T> {
        let object = owner.require_object(&self.contract.interface.key()).await?;
        T::bind(object, owner.clone(), self.contract.interface.clone())
    }
}
