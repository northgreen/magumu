//! 顺序准备、整批模式判定与原序结果配对。
use crate::content::{Call, ToolReply};
use crate::execution::*;
use crate::facts::ToolBatchCompleted;
use crate::interfaces::*;
use composition_compat::portable::{CallContext, ServiceRef};
use futures_util::future::join_all;

pub(crate) async fn execute(
    ctx: &CallContext,
    execution: &ExecutionId,
    turn: u64,
    prepared: &PreparedTurn,
    calls: Vec<Call>,
    events: ServiceRef<Events>,
    control: Control,
) -> ToolBatchCompleted {
    let mut work = Vec::with_capacity(calls.len());
    for call in &calls {
        let result =
            prepare(ctx, execution, turn, prepared, &calls, call, &control)
                .await;
        work.push((call.id.clone(), result));
    }
    let serial = prepared.serial
        || prepared.tools.iter().any(|binding| {
            binding.serial
                && calls
                    .iter()
                    .any(|call| call.tool == binding.definition.name)
        });
    let futures = work.into_iter().map(|(id, result)| {
        execute_one(ctx.clone(), id, result, events.clone(), control.clone())
    });
    let replies = if serial {
        let mut replies = Vec::with_capacity(calls.len());
        for future in futures {
            replies.push(future.await);
        }
        replies
    } else {
        join_all(futures).await
    };
    ToolBatchCompleted { calls, replies }
}

async fn prepare(
    ctx: &CallContext,
    execution: &ExecutionId,
    turn: u64,
    prepared: &PreparedTurn,
    calls: &[Call],
    call: &Call,
    control: &Control,
) -> CallResult<ServiceRef<PreparedCall>> {
    admit(ctx, control).await?;
    let binding = prepared
        .tools
        .iter()
        .find(|binding| binding.definition.name == call.tool)
        .ok_or_else(|| {
            CallFailure::kernel(
                FailureKind::Contract,
                "unknown_tool",
                "模型调用了未知工具",
            )
        })?;
    let batch = BatchRef {
        execution: execution.clone(),
        turn,
        calls: calls.to_vec(),
        generation: binding.generation.clone(),
    };
    ToolExecutorClient::new(binding.executor.object.clone(), ctx.clone())
        .map_err(CallFailure::managed)?
        .prepare(batch, call.clone(), control.clone())
        .await
        .map_err(CallFailure::managed)?
}

async fn execute_one(
    ctx: CallContext,
    id: InvocationId,
    prepared: CallResult<ServiceRef<PreparedCall>>,
    events: ServiceRef<Events>,
    control: Control,
) -> ToolReply {
    let output = async {
        let prepared = prepared?;
        admit(&ctx, &control).await?;
        PreparedCallClient::new(prepared.object, ctx.clone())
            .map_err(CallFailure::managed)?
            .execute(events, control)
            .await
            .map_err(CallFailure::managed)?
    }
    .await
    .map_err(|failure: CallFailure| failure.for_call(id.clone()));
    ToolReply {
        invocation: id,
        output,
    }
}

pub(crate) async fn admit(
    ctx: &CallContext,
    control: &Control,
) -> CallResult<()> {
    match control.status(ctx).await.map_err(CallFailure::managed)? {
        ControlState::Running => Ok(()),
        ControlState::Cancel => Err(CallFailure::cancelled()),
        ControlState::Stop => Err(CallFailure::kernel(
            FailureKind::Cancelled,
            "admission_stopped",
            "新增准入已停止",
        )),
    }
}
