//! 一条模型回复的批次边界：顺序准备、并发执行、有序回填。
use super::{PreparedTool, Worker};
use crate::{
    Error, Result, TaskCompletionRejection, ToolCall, ToolOutput, ToolSpec,
};

impl Worker {
    /// 串行声明约束整批；权限等级和实际资源互斥由现有执行器独立处理。
    pub(super) async fn run_tool_batch(
        &self,
        tools: &[ToolSpec],
        calls: Vec<ToolCall>,
    ) -> Result<bool> {
        let sequential = self.tool_execution
            == crate::config::ToolExecutionMode::Sequential
            || calls.iter().any(|call| {
                tools
                    .iter()
                    .any(|spec| spec.name == call.name && !spec.parallel)
            });
        let mixed = calls.len() > 1
            && calls.iter().any(|call| call.name == "task_complete");
        let mut outcome = BatchOutcome::default();
        if sequential {
            for call in calls {
                let prepared =
                    self.prepare_batch_call(tools, &call, mixed).await;
                let result =
                    self.execute_batch_call(prepared, call.clone()).await;
                outcome.observe(&call, &result);
                self.record_result(call, result).await?;
            }
        } else {
            let mut prepared = Vec::with_capacity(calls.len());
            for call in calls {
                let ready = self.prepare_batch_call(tools, &call, mixed).await;
                prepared.push((call, ready));
            }
            // join_all启动每个已准备调用；任何结果失败均不会丢弃其他future。
            let results = futures_util::future::join_all(
                prepared.into_iter().map(|(call, ready)| async move {
                    let result =
                        self.execute_batch_call(ready, call.clone()).await;
                    (call, result)
                }),
            )
            .await;
            // 全部排空后沿原调用顺序写入，下一请求只能看到完整工具组。
            for (call, result) in results {
                outcome.observe(&call, &result);
                self.record_result(call, result).await?;
            }
        }
        outcome.finish()
    }

    async fn prepare_batch_call(
        &self,
        tools: &[ToolSpec],
        call: &ToolCall,
        mixed: bool,
    ) -> Result<PreparedTool> {
        self.admit_tool().await?;
        if mixed && call.name == "task_complete" {
            return Err(Error::TaskCompletionRejected(
                TaskCompletionRejection::MixedBatch,
            ));
        }
        self.prepare_tool(tools, call).await
    }

    async fn execute_batch_call(
        &self,
        prepared: Result<PreparedTool>,
        call: ToolCall,
    ) -> Result<ToolOutput> {
        self.execute_prepared_tool(prepared?, call).await
    }
}

/// 所有结果回填后才传播预算错误或完成事实，保留每个已提交调用的配对。
#[derive(Default)]
struct BatchOutcome {
    quota_error: Option<Error>,
    completed: bool,
}

impl BatchOutcome {
    fn observe(&mut self, call: &ToolCall, result: &Result<ToolOutput>) {
        if let Err(error @ Error::TaskBudgetExceeded(_)) = result {
            self.quota_error = Some(error.clone());
        }
        self.completed |= call.name == "task_complete" && result.is_ok();
    }

    fn finish(self) -> Result<bool> {
        match self.quota_error {
            Some(error) => Err(error),
            None => Ok(self.completed),
        }
    }
}
