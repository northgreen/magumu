//! 事实确认是每一次外部副作用准入的屏障。
use crate::batch;
use crate::execution::*;
use crate::facts::*;
use crate::feedback::Feedback;
use crate::interfaces::*;
use crate::observation::Collector;
use composition_compat::portable::CallContext;
use composition_compat::{Result, component_interface};
use composition_host::{Application, LocalHost};
mod host;
use host::Host;

/// 在已有应用的本地域中执行，应用所有权始终留给装配者。
pub struct Loop {
    host: Host,
}
impl Loop {
    /// 复用装配者提供的应用创建执行循环；每次运行另建并排空执行 Scope。
    pub fn new(application: Application) -> Self {
        Self {
            host: Host::Application(application),
        }
    }

    /// 在 worker 所属 LocalSet 中构造，复用原应用的执行视图。
    pub fn in_domain(host: LocalHost) -> Self {
        Self {
            host: Host::Domain(std::rc::Rc::new(host)),
        }
    }
}
#[component_interface(
    namespace = "agent.kernel",
    name = "loop",
    version = 1,
    portable
)]
impl Loop {
    /// 必须在宿主 LocalSet 内调用；返回前确认最终 Drained 事实。
    pub async fn run(
        &self,
        parent: CallContext,
        input: Input,
        services: Services,
        control: Control,
    ) -> Result<Outcome> {
        let mut services = services;
        let scope = self.host.scope("agent.kernel.execution").await?;
        let context = CallContext::local(
            scope.context(),
            scope.context(),
            self.host.executor(),
        );
        let feedback = Feedback::default();
        let events = feedback.publish(
            &context,
            services.events.clone(),
            control.clone(),
        );
        let mut run = Run::new(
            input.execution,
            services.clone(),
            control,
            context,
            (self.host.clone(), scope.context()),
        );
        let result = match events {
            Ok(events) => {
                services.events = events;
                run.services = services;
                run.drive().await
            }
            Err(error) => Err(CallFailure::managed(error)),
        };
        let mut outcome = result.unwrap_or_else(outcome_for);
        if let Some(error) = feedback.failure() {
            outcome = Outcome::Failed(error);
        }
        if let Err(error) = scope.close().await {
            return Ok(Outcome::Failed(CallFailure::managed(error)));
        }
        // 原调用者上下文在工作 Scope 关闭后仍可记录最终事实。
        run.context = parent;
        match run.commit(FactBody::Drained(outcome.clone())).await {
            Ok(_) => Ok(outcome),
            Err(error) => Ok(Outcome::Failed(error)),
        }
    }
}
struct Run {
    seen_calls: std::collections::BTreeSet<InvocationId>,
    host: (Host, composition_compat::GuestContext),
    context: CallContext,
    services: Services,
    control: Control,
    cursor: Cursor,
}
impl Run {
    fn new(
        execution: ExecutionId,
        services: Services,
        control: Control,
        context: CallContext,
        host: (Host, composition_compat::GuestContext),
    ) -> Self {
        Self {
            seen_calls: std::collections::BTreeSet::new(),
            host,
            context,
            services,
            control,
            cursor: Cursor {
                execution,
                turn: 0,
                previous_model: None,
                previous_batch: None,
                confirmed: None,
            },
        }
    }
    async fn drive(&mut self) -> CallResult<Outcome> {
        loop {
            match self
                .control
                .status(&self.context)
                .await
                .map_err(CallFailure::managed)?
            {
                ControlState::Stop => return Ok(Outcome::Stopped),
                ControlState::Cancel => return Ok(Outcome::Cancelled),
                ControlState::Running => {}
            }
            self.waiting("prepare").await?;
            let source = TurnSourceClient::new(
                self.services.turns.object.clone(),
                self.context.clone(),
            )
            .map_err(CallFailure::managed)?;
            let next = source
                .next(self.cursor.clone(), self.control.clone())
                .await
                .map_err(CallFailure::managed)??;
            let NextTurn::Request(turn) = next else {
                return Ok(Outcome::Completed);
            };
            self.turn(*turn).await?;
            self.cursor.turn =
                self.cursor.turn.checked_add(1).ok_or_else(|| {
                    CallFailure::kernel(
                        FailureKind::Protocol,
                        "turn_exhausted",
                        "轮次耗尽",
                    )
                })?;
        }
    }
    async fn turn(&mut self, turn: PreparedTurn) -> CallResult<()> {
        validate_turn(&turn)?;
        self.commit(FactBody::RequestPrepared(turn.request.clone()))
            .await?;
        batch::admit(&self.context, &self.control).await?;
        self.waiting("model").await?;
        let mut model = self.generate(&turn).await;
        // 执行内身份在助手确认和工具准入之前冻结，失败候选也占用身份。
        if model
            .message
            .calls
            .iter()
            .any(|call| self.seen_calls.contains(&call.id))
        {
            model.failure = Some(CallFailure::kernel(
                FailureKind::Protocol,
                "reused_call_id",
                "同一执行跨轮复用了调用身份",
            ));
            self.control
                .cancel(&self.context)
                .await
                .map_err(CallFailure::managed)?;
        }
        self.seen_calls
            .extend(model.message.calls.iter().map(|call| call.id.clone()));
        self.commit(FactBody::ModelCompleted(Box::new(model.clone())))
            .await?;
        self.cursor.previous_model = Some(model.clone());
        self.cursor.previous_batch = None;
        if let Some(error) = model.failure {
            self.reject_calls(model.message.calls, &error).await?;
            let state = self
                .control
                .status(&self.context)
                .await
                .map_err(CallFailure::managed)?;
            if error.kind == FailureKind::Cancelled
                || state == ControlState::Cancel
                || error.kind == FailureKind::Storage
            {
                return Err(error);
            }
            // 提供者候选、上下文和工具集的选择权属于 TurnSource。
            return Ok(());
        }
        if model.message.calls.is_empty() {
            return Ok(());
        }
        if let Err(error) = self.waiting("tools").await {
            self.reject_calls(model.message.calls, &error).await?;
            return Err(error);
        }
        let (host, parent) = &self.host;
        let scope = match host.scope_in(parent, "agent.kernel.tools").await {
            Ok(scope) => scope,
            Err(error) => {
                let error = CallFailure::managed(error);
                self.reject_calls(model.message.calls, &error).await?;
                return Err(error);
            }
        };
        let context = CallContext::local(
            scope.context(),
            scope.context(),
            host.executor(),
        );
        let batch = batch::execute(
            &context,
            &self.cursor.execution,
            self.cursor.turn,
            &turn,
            model.message.calls,
            self.services.events.clone(),
            self.control.clone(),
        )
        .await;
        let drain = scope.close().await.map_err(CallFailure::managed);
        self.commit(FactBody::ToolBatchCompleted(batch.clone()))
            .await?;
        self.cursor.previous_batch = Some(batch);
        drain?;
        Ok(())
    }
    async fn reject_calls(
        &mut self,
        calls: Vec<crate::content::Call>,
        error: &CallFailure,
    ) -> CallResult<()> {
        if calls.is_empty() {
            return Ok(());
        }
        let replies = calls
            .iter()
            .map(|call| crate::content::ToolReply {
                invocation: call.id.clone(),
                output: Err(error.clone().for_call(call.id.clone())),
            })
            .collect();
        let batch = ToolBatchCompleted { calls, replies };
        self.commit(FactBody::ToolBatchCompleted(batch.clone()))
            .await?;
        self.cursor.previous_batch = Some(batch);
        Ok(())
    }
    async fn generate(&self, turn: &PreparedTurn) -> ModelCompleted {
        let collector = Collector::default();
        let result = async {
            let (host, parent) = &self.host;
            let scope = host
                .scope_in(parent, "agent.kernel.model")
                .await
                .map_err(CallFailure::managed)?;
            let context = CallContext::local(
                scope.context(),
                scope.context(),
                host.executor(),
            );
            let generated: CallResult<()> = async {
                let observer = collector
                    .publish(
                        &context,
                        self.cursor.execution.clone(),
                        self.services.events.clone(),
                        self.control.clone(),
                    )
                    .map_err(CallFailure::managed)?;
                ModelClient::new(turn.model.object.clone(), context)
                    .map_err(CallFailure::managed)?
                    .generate(
                        turn.request.clone(),
                        observer,
                        self.control.clone(),
                    )
                    .await
                    .map_err(CallFailure::managed)?
            }
            .await;
            let drained = scope.close().await.map_err(CallFailure::managed);
            generated.and(drained)
        }
        .await;
        if let Err(error) = result {
            collector.fail(error);
        }
        let completed = collector.finish();
        if completed
            .failure
            .as_ref()
            .is_some_and(|failure| failure.kind == FailureKind::Protocol)
        {
            let _ = self.control.cancel(&self.context).await;
        }
        completed
    }
    async fn waiting(&self, phase: &str) -> CallResult<()> {
        EventsClient::new(
            self.services.events.object.clone(),
            self.context.clone(),
        )
        .map_err(CallFailure::managed)?
        .publish(Event::Waiting {
            execution: self.cursor.execution.clone(),
            phase: phase.into(),
        })
        .await
        .map_err(CallFailure::managed)?
    }
    async fn commit(&mut self, body: FactBody) -> CallResult<Receipt> {
        let facts = FactsClient::new(
            self.services.facts.object.clone(),
            self.context.clone(),
        )
        .map_err(CallFailure::managed)?;
        let fact = Fact {
            execution: self.cursor.execution.clone(),
            turn: self.cursor.turn,
            body,
        };
        let sequence =
            facts.record(fact).await.map_err(CallFailure::managed)??;
        if sequence.execution != self.cursor.execution
            || sequence.owner_epoch.is_empty()
            || sequence.ordinal == 0
        {
            return Err(CallFailure::kernel(
                FailureKind::Ownership,
                "sequence_owner",
                "事实签发归属失配",
            ));
        }
        if let Some(previous) = &self.cursor.confirmed
            && previous.confirmed.owner_epoch != sequence.owner_epoch
        {
            return Err(CallFailure::kernel(
                FailureKind::Ownership,
                "sequence_epoch",
                "执行期间事实所有者代次变化",
            ));
        }
        let receipt = facts
            .confirm(sequence.clone())
            .await
            .map_err(CallFailure::managed)?
            .map_err(|error| sequence.annotate(error))?;
        check_receipt(&sequence, &receipt)?;
        self.cursor.confirmed = Some(receipt.clone());
        Ok(receipt)
    }
}
fn check_receipt(sequence: &Sequence, receipt: &Receipt) -> CallResult<()> {
    let confirmed = &receipt.confirmed;
    if confirmed.owner_epoch == sequence.owner_epoch
        && confirmed.execution == sequence.execution
        && confirmed.ordinal >= sequence.ordinal
    {
        return Ok(());
    }
    Err(CallFailure::kernel(
        FailureKind::Ownership,
        "receipt_bounds",
        "确认回执未覆盖请求序号",
    ))
}
fn outcome_for(error: CallFailure) -> Outcome {
    if error.code == "admission_stopped" {
        return Outcome::Stopped;
    }
    if error.kind == FailureKind::Cancelled {
        return Outcome::Cancelled;
    }
    Outcome::Failed(error)
}
fn validate_turn(turn: &PreparedTurn) -> CallResult<()> {
    let mut names = std::collections::BTreeSet::new();
    for binding in &turn.tools {
        if binding.generation.is_empty()
            || !names.insert(binding.definition.name.clone())
        {
            return Err(CallFailure::kernel(
                FailureKind::Contract,
                "tool_binding",
                "工具绑定代次或名称非法",
            ));
        }
    }
    let definitions: Vec<_> = turn
        .tools
        .iter()
        .map(|binding| binding.definition.clone())
        .collect();
    if definitions != turn.request.tools {
        return Err(CallFailure::kernel(
            FailureKind::Contract,
            "tool_definitions",
            "请求与工具绑定失配",
        ));
    }
    Ok(())
}
