//! 资源申请、共享事实及安全边界提醒；所有生产调用经 core 组件。
pub(crate) mod admission;
#[cfg(test)]
mod boundary_tests;
mod child_wait;
mod config;
mod monitor;
mod request;
pub(crate) use child_wait::wait_child;
/// 回收已登记外部进程并提交终态资源事实，须保留原Child直到完成。
pub use child_wait::wait_child as reap_external_child;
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
#[cfg(test)]
mod shared_tests;
#[cfg(test)]
mod tests;
mod tools;
pub use config::ResourceSettings;
pub use ledger::{Owner, ResourceError, Status};
pub(crate) use runtime::{boundary, child, install, run};
/// 将外部完整Agent的进程纳入真实Run资源监控；须在spawn后立即登记。
pub use runtime::child as track_external_child;
pub use service::{
    ResourceBudget, ResourceBudgetClient, ResourceBudgetInputs, ResourceScope, ResourceScopeClient,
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
