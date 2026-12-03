//! 资源申请、共享事实及安全边界提醒；所有生产调用经 core 组件。
pub(crate) mod admission;
#[cfg(test)]
mod boundary_tests;
mod child_wait;
mod config;
mod monitor;
mod request;
pub(crate) use child_wait::record as finish_child;
pub(crate) use child_wait::wait_child;
pub use child_wait::{ExternalChild, external_child};
pub use monitor::ResourceObserver;
pub use request::Allocation;
#[cfg(test)]
mod child_tests;
mod ledger;
#[cfg(test)]
mod lifecycle_tests;
mod process;
mod runtime;
mod sampling;
mod scan;
pub mod sensor;
mod service;
pub(crate) mod session_bridge;
mod session_ledger;
pub(crate) mod session_processes;
mod session_sampling;
#[cfg(all(test, target_os = "linux"))]
mod session_tests;
#[cfg(test)]
mod shared_tests;
#[cfg(test)]
mod tests;
mod tools;
pub use config::ResourceSettings;
pub use ledger::{Owner, ResourceError, Status};
pub(crate) use runtime::{boundary, child, install, run};
pub use service::{
    ResourceBudget, ResourceBudgetClient, ResourceBudgetInputs, ResourceScope,
    ResourceScopeClient,
};
pub use tools::register;

/// 可信宿主使用的私有管理接口，普通扩展只能持有自己的 ResourceScope。
pub const INTERFACE: &str = "agent.resource_budget/v1";
pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}
pub(super) fn bridge(error: composition_compat::Error) -> crate::Error {
    crate::Error::Protocol(format!("资源组件调用失败：{error}"))
}
