//! 共享计算预算的有界业务失败分类。
use composition_compat::{ComponentValue, PortableValue};
use serde::{Deserialize, Serialize};

/// 计算准入或受管任务执行失败，保留可匹配的稳定原因。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.compute_error", version = 1)]
pub enum ComputeError {
    /// 等待者预算已经占满。
    Busy,
    /// 应用计算池已经关闭。
    Closed,
    /// 输入拥有型容量超过计算池字节预算。
    PayloadTooLarge,
    /// 受管计算任务失败或执行环境失效。
    Failed,
}
impl From<composition_compat::Error> for ComputeError {
    fn from(error: composition_compat::Error) -> Self {
        match error {
            composition_compat::Error::Busy => Self::Busy,
            composition_compat::Error::Closed => Self::Closed,
            composition_compat::Error::PayloadTooLarge => Self::PayloadTooLarge,
            _ => Self::Failed,
        }
    }
}
pub(crate) fn map(error: composition_compat::Error) -> crate::Error {
    crate::Error::Compute(error.into())
}
