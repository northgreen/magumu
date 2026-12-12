//! 样本批次在模型与工具两个生产调用面均须具有共同在途区间。
use super::producer::RunObservation;
use super::report::{BenchResult, require};
use magumu_run_controller::Id;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn verify(
    runs: &BTreeMap<Id, RunObservation>,
    sample: &RunObservation,
    expected_agents: usize,
) -> BenchResult<()> {
    require(
        runs.len() <= expected_agents,
        "no more Run observations than configured Agents",
    )?;
    let observed_agents: BTreeSet<_> =
        runs.values().filter_map(|run| run.audit.agent).collect();
    let observed_tasks: BTreeSet<_> =
        runs.values().filter_map(|run| run.audit.task).collect();
    require(
        observed_agents.len() == runs.len()
            && observed_tasks.len() == runs.len(),
        "concurrent Run observations carry distinct Agents and Tasks",
    )?;
    let id = sample.audit.run.ok_or("observed Run identity missing")?;
    let current = runs.get(&id).ok_or("observed Run missing")?;
    require(
        std::ptr::eq(current, sample),
        "sample is its own observation",
    )?;
    Ok(())
}
