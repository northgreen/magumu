//! 同一受检绑定同时产生依赖声明与激活解析；不会从调用者目录自动猜测服务
use crate::{Contract, GuestContext, InterfaceId, Object, Result};
use std::marker::PhantomData;

/// 接口宏为客户端实现；业务不再重复填写接口名和new_at
pub trait ClientBinding: Sized + 'static {
    /// 默认根身份，只描述协议而不获取对象
    fn interface_id() -> InterfaceId;
    /// 用动态根身份生成完整方法与DTO描述
    fn contract_at(interface: InterfaceId) -> Contract;
    /// 核对对象指纹后创建客户端；context决定调用记账而不替换对象
    fn bind(
        object: Object,
        context: GuestContext,
        interface: InterfaceId,
    ) -> Result<Self>;
}

/// 准备阶段冻结的依赖身份，声明和每次激活解析复用同一契约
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
    /// 使用客户端默认身份准备并校验描述
    pub fn new() -> Result<Self> {
        Self::at(T::interface_id())
    }
    /// 固定动态身份；非法描述返回错误，之后不会重新求值身份
    pub fn at(interface: InterfaceId) -> Result<Self> {
        let contract = T::contract_at(interface);
        contract.validate()?;
        Ok(Self {
            contract,
            marker: PhantomData,
        })
    }
    /// 借用准备时冻结的依赖声明
    pub fn contract(&self) -> &Contract {
        &self.contract
    }
    /// 在本次激活owner下解析真实对象，不允许解析未声明依赖
    pub async fn resolve(&self, owner: &GuestContext) -> Result<T> {
        let object =
            owner.require_object(&self.contract.interface.key()).await?;
        T::bind(object, owner.clone(), self.contract.interface.clone())
    }
}
