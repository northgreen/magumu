//! Run、租约与内核执行身份只在外围绑定。
use crate::Id;
use magumu_agent::ExecutionId;

pub(crate) fn execution(run: Id) -> ExecutionId {
    ExecutionId(format!("run_controller.run:{run}"))
}

pub(crate) fn owner(run: Id, lease: u64) -> String {
    format!("run_controller.run:{run}:lease:{lease}")
}
