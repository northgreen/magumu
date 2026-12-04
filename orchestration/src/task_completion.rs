//! 当前显式任务的完成协议；真实 caller 由 Actor 的 Run/lease 记录确定。
use crate::coordinator::Engine;
use crate::*;
use serde_json::json;

pub(crate) fn spec() -> ToolSpec {
    ToolSpec {
        name: "task_complete".into(),
        description: "提交当前显式任务的执行完成，进入 AwaitingReview 等待可信用户验收。必须单独调用；完成后停止本次模型循环。目标来自真实 Run 与 lease，参数只能提供结果摘要。".into(),
        input: json!({
            "type": "object",
            "properties": {
                "summary": {"type": "string", "minLength": 1,
                    "maxLength": 8192}
            },
            "required": ["summary"],
            "additionalProperties": false
        }),
        output: json!({"type": "object"}),
        generation: 0,
        permission: Permission::Read,
        parallel: false,
        default_policy: None,
    }
}
impl Engine {
    /// 显式任务必须在付费生成前具备真实工具完成通道。
    pub(crate) fn task_model_ready(
        &self,
        agent: Id,
        model: Option<&str>,
    ) -> Result<()> {
        let owner = self.snapshot.subject(agent).ok_or(Error::Cancelled)?;
        let model = model.unwrap_or(&owner.model);
        let unsupported = owner.backend.is_some()
            || self
                .config
                .providers
                .iter()
                .flat_map(|provider| {
                    provider.models.iter().map(move |item| (provider, item))
                })
                .any(|(provider, item)| {
                    provider.model_id(item) == model
                        && item.tools == Some(false)
                })
            || self
                .snapshot
                .model_metadata
                .get(model)
                .is_some_and(|item| item.metadata.tools == Some(false));
        if unsupported {
            return Err(Error::TaskCompletionUnavailable(model.into()));
        }
        Ok(())
    }
    pub(crate) fn check_task_completion(&self, run: Id) -> Result<()> {
        use TaskCompletionRejection as Reason;
        let reject = |reason| Error::TaskCompletionRejected(reason);
        let execution = self
            .snapshot
            .runs
            .get(&run)
            .ok_or_else(|| reject(Reason::Stale))?;
        let ExecutionSubject::Task(task) = execution.subject else {
            return Err(reject(Reason::NotExplicitTask));
        };
        let task = self
            .snapshot
            .tasks
            .get(&task)
            .ok_or_else(|| reject(Reason::Stale))?;
        if task.lease != execution.lease
            || task.assigned != Some(execution.agent)
        {
            return Err(reject(Reason::Stale));
        }
        if task.completion.is_some() {
            return Err(reject(Reason::AlreadyCompleted));
        }
        let control = self
            .controls
            .get(&run)
            .ok_or_else(|| reject(Reason::Stale))?;
        if control.cancel.is_cancelled()
            || control.stop.is_cancelled()
            || matches!(
                task.state,
                TaskState::Cancelling | TaskState::Cancelled
            )
        {
            return Err(reject(Reason::Cancelled));
        }
        let caller = self
            .snapshot
            .subject(execution.agent)
            .ok_or_else(|| reject(Reason::Stale))?;
        if caller.current != Some(task.id)
            || task.attempts.last() != Some(&run)
            || self.snapshot.subagents.contains_key(&run)
        {
            return Err(reject(Reason::Stale));
        }
        Ok(())
    }

    /// Authorize 的既有确认队列保证回执晚于此完成事实的检查点。
    pub(crate) fn complete_task(
        &mut self,
        agent: Id,
        task: Id,
        run: Id,
        lease: u64,
        summary: String,
    ) -> Result<TaskCompletion> {
        self.check_task_completion(run)?;
        let execution = self.snapshot.runs.get(&run).ok_or(Error::Cancelled)?;
        if execution.agent != agent
            || execution.task != task
            || execution.lease != lease
        {
            return Err(Error::TaskCompletionRejected(
                TaskCompletionRejection::Stale,
            ));
        }
        let task = self
            .snapshot
            .tasks
            .get_mut(&execution.task)
            .ok_or(Error::Cancelled)?;
        task.completion = Some(TaskCompletion {
            agent: execution.agent,
            run,
            lease: execution.lease,
            summary,
        });
        // 完成事实先持久确认；Worker 排空结果、Scope 与子域后才开放人工验收。
        task.revision += 1;
        let value = task.completion.clone().unwrap();
        self.snapshot
            .task_metadata
            .entry(task.id)
            .or_default()
            .artifact = Some(value.lease);
        self.publish(EventKind::Changed);
        Ok(value)
    }
}
