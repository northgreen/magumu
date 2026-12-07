//! 单次资源意图使用明确整数单位；所有上限来自可信配置。
use super::*;

/// 模型可提出的绝对额度与合作式CPU/内存目标；没有主体或根路径参数。
#[derive(Clone, Debug, composition_compat::ComponentValue)]
#[component_value(name = "agent.resource_allocation", version = 1)]
pub struct Allocation {
    /// 新增磁盘绝对字节量，正整数。
    pub disk_bytes: u64,
    /// 累计CPU秒目标，正整数；省略沿用当前目标。
    pub cpu_seconds: Option<u64>,
    /// 核心当量目标，正整数，独立于累计秒。
    pub cpu_cores: Option<u64>,
    /// 并发目标，正整数，当前为合作式提示。
    pub concurrency: Option<u64>,
    /// 内存意图字节量，正整数；共享宿主观测仍按应用报告。
    pub memory_bytes: Option<u64>,
}
impl Allocation {
    pub(super) fn disk(disk_bytes: u64) -> Self {
        Self {
            disk_bytes,
            cpu_seconds: None,
            cpu_cores: None,
            concurrency: None,
            memory_bytes: None,
        }
    }
    pub(super) fn validate(
        &self,
        config: &ResourceSettings,
    ) -> Result<(), ResourceError> {
        for (value, maximum) in [
            (self.cpu_seconds, config.task_cpu_seconds.get()),
            (self.cpu_cores, config.task_cpu_cores.get()),
            (self.concurrency, config.task_concurrency.get()),
            (self.memory_bytes, config.host_memory_bytes.get()),
        ] {
            if value.is_some_and(|value| value == 0 || value > maximum) {
                return Err(ResourceError::RequestLimit);
            }
        }
        Ok(())
    }
}
pub(super) fn apply(
    state: &mut ledger::Ledger,
    run: crate::Id,
    request: Allocation,
    approved: bool,
) -> Result<Status, ResourceError> {
    request.validate(&state.config)?;
    if !approved && request.disk_bytes > state.config.task_disk_bytes.get() {
        return Err(ResourceError::RequestLimit);
    }
    state.request(run, request.disk_bytes)?;
    let claim = state.claims.get_mut(&run).ok_or(ResourceError::Released)?;
    let before = (
        claim.cpu_seconds,
        claim.cpu_cores,
        claim.concurrency,
        claim.memory_bytes,
    );
    if let Some(value) = request.cpu_seconds {
        claim.cpu_seconds = value;
    }
    if let Some(value) = request.cpu_cores {
        claim.cpu_cores = value;
    }
    if let Some(value) = request.concurrency {
        claim.concurrency = value;
    }
    if let Some(value) = request.memory_bytes {
        claim.memory_bytes = value;
    }
    if before
        != (
            claim.cpu_seconds,
            claim.cpu_cores,
            claim.concurrency,
            claim.memory_bytes,
        )
    {
        claim.revision += 1;
    }
    state.status(run)
}
