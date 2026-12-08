//! 调用方持有的类型化描述准备结果，不保留权限或代码实例。
use super::PortableExport;
use crate::{ContractDescriptor, Result};
use std::marker::PhantomData;

/// 为同一导出类型冻结描述；由调用方 owner 持有并随其释放。
///
/// 每次发布仍独立创建端点、代码 owner 关联及授权状态。
pub struct PreparedExport<T: PortableExport> {
    pub(super) descriptor: ContractDescriptor,
    marker: PhantomData<fn() -> T>,
}

impl<T: PortableExport> PreparedExport<T> {
    /// 完整校验并冻结类型描述；失败时保留原契约错误。
    pub fn new() -> Result<Self> {
        Ok(Self {
            descriptor: T::contract_descriptor()?,
            marker: PhantomData,
        })
    }
    /// 克隆共享的冻结描述，供可信处理器适配；不携带发布权限。
    pub fn descriptor(&self) -> ContractDescriptor {
        self.descriptor.clone()
    }
}

impl<T: PortableExport> Clone for PreparedExport<T> {
    fn clone(&self) -> Self {
        Self {
            descriptor: self.descriptor.clone(),
            marker: PhantomData,
        }
    }
}

#[cfg(test)]
#[path = "prepared_tests.rs"]
mod tests;
