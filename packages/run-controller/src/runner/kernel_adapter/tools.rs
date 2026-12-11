//! 工具提供者只做业务准入和执行；批次调度、排空及配对归内核。
use super::super::tool_timing::Timing;
use super::*;
use crate::{TaskCompletionRejection, ToolCall, ToolSpec};
use magumu_tools_provider::object;

impl Worker {
    pub(super) fn call_timing(
        &self,
        tools: &[ToolSpec],
        call: &ToolCall,
    ) -> Timing {
        if !super::super::tool_timing::enabled() {
            return Timing::disabled();
        }
        Timing::new(
            self.agent.id,
            self.run,
            &call.id,
            tools.iter().find(|spec| spec.name == call.name),
        )
    }
}
impl Adapter {
    pub(super) fn bindings(
        self: &Rc<Self>,
        ctx: &CallContext,
        prepared: Rc<Prepared>,
        definitions: Vec<k::model::ToolDefinition>,
        actions: Vec<ToolSpec>,
    ) -> Result<Vec<k::ToolBinding>> {
        validate_definitions(&prepared.request.tools, &definitions)?;
        // 原动作只随本轮执行能力冻结，模型目录与请求记录共用投影。
        let actions = Rc::new(actions);
        let state = self.clone();
        let frozen = prepared.clone();
        let executor =
            k::ToolExecutor(Rc::new(move |ctx, (batch, call, _)| {
                let state = state.clone();
                let frozen = frozen.clone();
                let actions = actions.clone();
                Box::pin(async move {
                    let invocation = call.id.clone();
                    let result = state
                        .prepare_call(&ctx, &frozen, actions, batch, call)
                        .await;
                    Ok(result.map_err(|error| {
                        state.failures.encode(error, Some(invocation))
                    }))
                })
            }));
        let executor = ServiceRef::new(
            ctx.publish_prepared(Rc::new(executor), &self.contracts.tools)
                .map_err(convert::bridge)?,
        )
        .map_err(convert::bridge)?;
        Ok(prepared
            .request
            .tools
            .iter()
            .zip(definitions)
            .map(|(spec, definition)| k::ToolBinding {
                definition,
                generation: format!(
                    "{}:{}",
                    prepared.binding_revision, spec.generation
                ),
                serial: !spec.parallel,
                executor: executor.clone(),
            })
            .collect())
    }
    async fn prepare_call(
        self: &Rc<Self>,
        ctx: &CallContext,
        frozen: &Rc<Prepared>,
        actions: Rc<Vec<ToolSpec>>,
        batch: k::BatchRef,
        call: k::content::Call,
    ) -> Result<ServiceRef<k::PreparedCall>> {
        if batch.execution != identity::execution(self.worker.run)
            || !batch.calls.contains(&call)
        {
            return Err(Error::Protocol("工具批次的执行/调用身份失配".into()));
        }
        let spec = frozen
            .request
            .tools
            .iter()
            .find(|spec| spec.name == call.tool)
            .ok_or_else(|| Error::ToolUnavailable(call.tool.clone()))?;
        if batch.generation
            != format!("{}:{}", frozen.binding_revision, spec.generation)
        {
            return Err(Error::ToolUnavailable(call.tool.clone()));
        }
        let mut old_call = convert::old_call(&call)?;
        crate::schema::validate(&spec.input, &old_call.arguments)?;
        // 模型事实保留 send，执行和字段策略继续消费原动作键及参数。
        let action =
            object::decode(&actions, &old_call.name, &old_call.arguments)
                .map_err(Error::InvalidArguments)?;
        old_call.name = action.tool;
        old_call.arguments = action.arguments;
        let timing = self.worker.call_timing(&actions, &old_call);
        let serial = self.worker.tool_execution
            == crate::config::ToolExecutionMode::Sequential
            || frozen.request.tools.iter().any(|spec| {
                !spec.parallel
                    && batch.calls.iter().any(|call| call.tool == spec.name)
            });
        // 内核先准备整批；串行批次的业务准入随各调用执行。
        let ready = if serial {
            None
        } else {
            Some(
                self.admit_call(&actions, &batch, &old_call, &timing)
                    .await?,
            )
        };
        self.timings.borrow_mut().insert(call.id.clone(), timing);
        let ready = Rc::new(RefCell::new(Some(ready)));
        let state = self.clone();
        let execute = k::PreparedCall(Rc::new(move |ctx, (events, _)| {
            let state = state.clone();
            let ready = ready.borrow_mut().take();
            let consumed = ready.is_some();
            let actions = actions.clone();
            let batch = batch.clone();
            let call = call.clone();
            let old_call = old_call.clone();
            Box::pin(async move {
                let result = async {
                    let ready = ready.ok_or_else(|| {
                        Error::Protocol("已消费的工具执行能力禁止重放".into())
                    })?;
                    let timing = state
                        .timings
                        .borrow_mut()
                        .remove(&call.id)
                        .unwrap_or_else(Timing::disabled);
                    let ready = match ready {
                        Some(ready) => ready,
                        None => {
                            state
                                .admit_call(
                                    &actions, &batch, &old_call, &timing,
                                )
                                .await?
                        }
                    };
                    let output = timing
                        .measure(
                            "execute",
                            state.worker.execute_prepared_tool(
                                ready,
                                old_call,
                                (ctx, events),
                            ),
                        )
                        .await;
                    state.timings.borrow_mut().insert(call.id.clone(), timing);
                    convert::output(output?)
                }
                .await;
                if consumed {
                    // 捕获实际返回时间，避免通道或同批调用等待计入耗时。
                    let finished_ms = crate::now_ms();
                    let _ = state
                        .worker
                        .send(WorkerEvent::ToolReturned {
                            run: state.worker.run,
                            call: call.id.0.clone(),
                            finished_ms,
                        })
                        .await;
                }
                Ok(result.map_err(|error| {
                    state.failures.encode(error, Some(call.id))
                }))
            })
        }));
        ServiceRef::new(ctx.publish(Rc::new(execute)).map_err(convert::bridge)?)
            .map_err(convert::bridge)
    }

    async fn admit_call(
        &self,
        actions: &[ToolSpec],
        batch: &k::BatchRef,
        call: &ToolCall,
        timing: &Timing,
    ) -> Result<super::super::PreparedTool> {
        timing
            .measure("prepare_admission", async {
                timing
                    .measure("budget_admission", self.worker.admit_tool())
                    .await?;
                if batch.calls.len() > 1
                    && crate::task_tools::is_exit(&call.name)
                {
                    return Err(Error::TaskCompletionRejected(
                        TaskCompletionRejection::MixedBatch,
                    ));
                }
                timing
                    .measure(
                        "authorization_prepare",
                        self.worker.prepare_tool(actions, call),
                    )
                    .await
            })
            .await
    }
}

fn validate_definitions(
    specs: &[ToolSpec],
    definitions: &[k::model::ToolDefinition],
) -> Result<()> {
    if specs.len() != definitions.len()
        || specs
            .iter()
            .zip(definitions)
            .any(|(spec, definition)| spec.name != definition.name)
    {
        return Err(Error::Protocol("冻结工具定义与绑定元数据失配".into()));
    }
    Ok(())
}

#[cfg(test)]
#[path = "tool_definitions_tests.rs"]
mod definition_tests;
