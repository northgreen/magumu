//! 下一候选、持久预算和显式Task续写属于外围策略。
use super::*;
use crate::{ExecutionSubject, Message, TaskBudgetDimension};
use magumu_agent::facts::Cursor;
use std::collections::{BTreeSet, VecDeque};
#[path = "turn_conversion.rs"]
mod conversion;

pub(super) struct Route {
    remaining: Option<usize>,
    pending: VecDeque<String>,
    visited: BTreeSet<String>,
    transfers: usize,
    thinking: Option<magumu_knowledge::Thinking>,
    pub parent: Option<usize>,
}
impl Route {
    pub fn new(remaining: Option<usize>) -> Self {
        Self {
            remaining,
            pending: Default::default(),
            visited: Default::default(),
            transfers: 0,
            thinking: None,
            parent: None,
        }
    }
    fn target(&mut self, prepared: &Prepared, error: &Error) -> Result<String> {
        use crate::model_selection::failover;
        if !failover::eligible(error)
            || self.transfers >= failover::MAX_TRANSFERS
        {
            return Err(error.clone());
        }
        self.pending.extend(prepared.failover.iter().cloned());
        while let Some(target) = self.pending.pop_front() {
            if self.visited.insert(target.clone()) {
                self.transfers += 1;
                self.parent = Some(prepared.request_index);
                return Ok(target);
            }
        }
        Err(error.clone())
    }
    fn begin(&mut self, worker: &Worker) -> Result<()> {
        if self.remaining == Some(0) {
            return Err(
                if matches!(worker.subject, ExecutionSubject::Task(_)) {
                    Error::TaskBudgetExceeded(
                        TaskBudgetDimension::ModelRequests,
                    )
                } else {
                    Error::InvalidTransition(
                        "maximum model steps exceeded".into(),
                    )
                },
            );
        }
        self.remaining = self.remaining.map(|count| count - 1);
        self.pending.clear();
        self.visited.clear();
        self.transfers = 0;
        self.parent = None;
        Ok(())
    }
}
impl Adapter {
    pub(super) async fn next(
        self: &Rc<Self>,
        ctx: &CallContext,
        cursor: Cursor,
    ) -> Result<k::NextTurn> {
        let worker = &self.worker;
        if cursor.execution != identity::execution(worker.run) {
            return Err(Error::Protocol("TurnSource执行身份失配".into()));
        }
        crate::resources::boundary(worker).await?;
        if worker.cancel.is_cancelled() || worker.stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let failed = cursor
            .previous_model
            .as_ref()
            .and_then(|model| model.failure.as_ref());
        let interrupted = failed.is_some_and(|failure| {
            failure.kind == magumu_agent::FailureKind::Interrupted
        });
        let prepared = if let Some(failure) = failed.filter(|_| !interrupted) {
            let error = self.model_failure(failure);
            let previous = self.prepared()?;
            let (target, thinking) = {
                let mut route = self.route.borrow_mut();
                let target = route.target(&previous, &error)?;
                (target, route.thinking.clone())
            };
            let next = worker.prepare_frozen_model(&target, thinking).await?;
            if next.over_budget {
                return Err(Error::ContextBudgetExceeded);
            }
            next
        } else {
            if !interrupted && self.finished(&cursor).await? {
                return Ok(k::NextTurn::Finish);
            }
            self.route.borrow_mut().begin(worker)?;
            let prepared = worker.prepare().await?;
            let next = worker.request(prepared).await?;
            self.route.borrow_mut().thinking = next.request.thinking.clone();
            next
        };
        self.route
            .borrow_mut()
            .visited
            .insert(prepared.model_name.clone());
        let (prepared, request, expected, definitions, actions) =
            conversion::prepare(
                worker.client.application().compute(),
                prepared,
                worker.run,
                cursor.turn,
            )
            .await?;
        if worker.cancel.is_cancelled() || worker.stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let prepared = Rc::new(prepared);
        let model = {
            self.model(ctx, prepared.clone(), expected)
                .map_err(convert::bridge)
        }?;
        let tools =
            { self.bindings(ctx, prepared.clone(), definitions, actions) }?;
        self.prepared.replace(Some(prepared));
        Ok(k::NextTurn::Request(Box::new(k::PreparedTurn {
            request,
            model,
            tools,
            serial: worker.tool_execution
                == crate::config::ToolExecutionMode::Sequential,
        })))
    }
    async fn finished(&self, cursor: &Cursor) -> Result<bool> {
        if let Some(batch) = &cursor.previous_batch {
            let mut complete = false;
            for (call, reply) in batch.calls.iter().zip(&batch.replies) {
                if let Err(failure) = &reply.output {
                    let error = self.failures.decode(failure);
                    if matches!(error, Error::TaskBudgetExceeded(_)) {
                        return Err(error);
                    }
                }
                complete |= crate::task_tools::is_exit(&call.tool)
                    && reply.output.is_ok();
            }
            return Ok(complete);
        }
        let Some(model) = &cursor.previous_model else {
            return Ok(false);
        };
        if !model.message.calls.is_empty() {
            return Err(Error::Protocol("模型调用缺少完整批次回执".into()));
        }
        if !matches!(self.worker.subject, ExecutionSubject::Task(_)) {
            let pending = self
                .worker
                .request_control(|reply| {
                    crate::request_control::Operation::Pending { reply }
                })
                .await?;
            return Ok(!pending);
        }
        let prepared = self.prepared()?;
        let exit = if prepared
            .request
            .tools
            .iter()
            .any(|tool| tool.name == "task_review")
        {
            "task_review"
        } else {
            "task_complete"
        };
        self.worker
            .send(WorkerEvent::Messages {
                run: self.worker.run,
                messages: vec![Message::text(
                    "user",
                    format!(
                        "当前显式 Task {} 尚未提交退出协议。\
                 请继续处理任务与验收标准，完成后单独调用 {exit}；\
                 遇到明确阻塞或失败时单独调用 task_stop。\
                 自然语言声明仅为正文，后续请求继续受持久预算约束。",
                        self.worker.task,
                    ),
                )],
            })
            .await?;
        Ok(false)
    }
}
