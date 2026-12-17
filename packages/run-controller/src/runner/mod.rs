//! Run 执行与单写者提交分离；policy 维护实时执行权，worker 等待外部能力
mod archived_slot;
mod capabilities;
mod context_selection;
mod context_tools;
mod engine;
mod external;
mod frozen_summary_source;
mod history;
mod inspection;
mod policy;
mod progress;
mod remote_report;
pub(crate) mod worker;
pub(crate) use context_tools::specs as context_specs;
pub(crate) use engine::{Authorization, Prepared, Worker, WorkerEvent};
pub(crate) use inspection::{InspectionRevision, InspectionSeed};
#[cfg(test)]
mod object_send_tests;
mod role_inspection;
mod tool_inspection;
