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
    pub(crate) fn task_model_ready(
        &self,
        agent: Id,
        model: Option<&str>,
    ) -> Result<()> {
        let owner = self.snapshot.subject(agent).ok_or(Error::Cancelled)?;
        let model = model.unwrap_or(&owner.model);
        let capability = self.task_model_capability(owner, model);
        magumu_tasks::task_model_ready(model, capability.unsupported)
            .map_err(Into::into)
    }
    pub(crate) fn task_model_capability(
        &self,
        owner: &Agent,
        model: &str,
    ) -> magumu_tasks::ReviewCapability {
        let unsupported = owner.backend.is_some()
            || self.config.providers.iter().any(|provider| {
                provider.models.iter().any(|item| {
                    provider.model_id(item) == model
                        && item.tools == Some(false)
                })
            })
            || self
                .snapshot
                .model_metadata
                .get(model)
                .is_some_and(|item| item.metadata.tools == Some(false));
        magumu_tasks::ReviewCapability {
            model: model.into(),
            unsupported,
        }
    }
    pub(crate) fn completion_control(
        &self,
        run: Id,
    ) -> magumu_tasks::CompletionControl {
        let control = self.controls.get(&run);
        let current = self
            .snapshot
            .runs
            .get(&run)
            .and_then(|run| self.snapshot.subject(run.agent))
            .and_then(|agent| agent.current);
        magumu_tasks::CompletionControl {
            present: control.is_some(),
            cancelled: control.is_some_and(|item| item.cancel.is_cancelled()),
            stopped: control.is_some_and(|item| item.stop.is_cancelled()),
            current,
        }
    }
    pub(crate) fn check_task_completion(&self, run: Id) -> Result<()> {
        magumu_tasks::check_task_completion(
            &self.snapshot,
            run,
            self.completion_control(run),
        )
        .map_err(Into::into)
    }
    pub(crate) fn complete_task(
        &mut self,
        agent: Id,
        task: Id,
        run: Id,
        lease: u64,
        summary: String,
    ) -> Result<TaskCompletion> {
        let decision = magumu_tasks::complete_task(
            &self.snapshot,
            self.completion_control(run),
            TaskCompletion {
                agent,
                run,
                lease,
                summary,
            },
            task,
        )?;
        let value = decision.apply_to(&mut self.snapshot)?;
        self.publish(EventKind::Changed);
        Ok(value)
    }
}
