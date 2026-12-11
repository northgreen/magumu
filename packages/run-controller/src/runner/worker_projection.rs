//! 完整拥有型Prepared在共享compute中复制投影输入；业务提交仍归Actor。
use super::*;
use crate::components::context::Projection;
use crate::compute_payload::{Heap, sum};
use composition_host::compute::ComputePool;

impl Heap for Prepared {
    fn heap(&self) -> usize {
        let Prepared {
            role,
            replay_domain,
            failover,
            selection,
            summary_models,
            context_usage,
            workspace,
            instructions,
            request,
            session,
            system,
            live,
            model_name,
            request_index: _,
            summary_thinking: _,
            compression_timeout: _,
            binding_revision: _,
            policy_revision: _,
            builder: _,
            compress: _,
            over_budget: _,
        } = self;
        let path = match workspace {
            crate::protocol::PathValue::Unix { bytes } => bytes.0.capacity(),
            crate::protocol::PathValue::Windows { units } => {
                units.capacity().saturating_mul(std::mem::size_of::<u16>())
            }
        };
        let summaries = summary_models.iter().fold(
            summary_models
                .capacity()
                .saturating_mul(std::mem::size_of::<(
                    String,
                    ContextBuilder,
                    Option<usize>,
                )>()),
            |bytes, (model, _, _)| bytes.saturating_add(model.capacity()),
        );
        sum(&[
            role.heap(),
            replay_domain.heap(),
            failover.heap(),
            selection.heap(),
            summaries,
            context_usage.heap(),
            path,
            instructions.heap(),
            request.heap(),
            session.heap(),
            system.heap(),
            live.heap(),
            model_name.heap(),
        ])
    }
}

pub(super) async fn prepare(
    compute: ComputePool,
    prepared: Prepared,
) -> Result<(Prepared, Projection)> {
    prepare_with(compute, prepared, || {}).await
}

async fn prepare_with(
    compute: ComputePool,
    mut prepared: Prepared,
    before: impl FnOnce() + Send + 'static,
) -> Result<(Prepared, Projection)> {
    fn assert_send<T: Send + 'static>() {}
    assert_send::<Prepared>();
    let bytes = crate::compute_payload::capacity(&prepared);
    compute
        .run(bytes, move || {
            before();
            {
                // Actor 继续复核原动作目录；模型正文和计数消费相同投影。
                let tools = magumu_tools_provider::object::project(
                    &prepared.request.tools,
                );
                if let Some(runtime) = prepared.system.runtime.as_mut() {
                    runtime.tools =
                        tools.iter().map(|tool| tool.name.clone()).collect();
                }
                let input = Projection {
                    role: Some(prepared.role.clone()),
                    workspace: prepared.workspace.clone(),
                    session: projection_session(
                        &prepared.session,
                        prepared.replay_domain.as_deref(),
                    ),
                    builder: prepared.builder.clone(),
                    system: prepared.system.clone(),
                    live: prepared.live.clone(),
                    tools,
                    model: prepared.model_name.clone(),
                };
                (prepared, input)
            }
        })
        .await
        .map_err(crate::compute_error::map)
}

/// 用量归因遍历完整冻结请求，随拥有型Prepared在计算域执行。
pub(super) async fn attribute_usage(
    compute: ComputePool,
    mut prepared: Prepared,
    tokens: usize,
    materialized: bool,
    runtime: Option<usize>,
    run: crate::Id,
) -> Result<Prepared> {
    let bytes = crate::compute_payload::capacity(&prepared);
    compute
        .run(bytes, move || {
            let mut request = prepared.request.clone();
            request.tools =
                magumu_tools_provider::object::project(&prepared.request.tools);
            prepared.context_usage = Some(crate::ContextUsage::attribute(
                &request,
                tokens,
                prepared.builder.limit,
                prepared.builder.output_reserve,
                prepared.builder.budget()?,
                crate::context_usage::UsageLayout {
                    materialized,
                    runtime,
                    run: Some(run),
                    draft: None,
                },
            )?);
            Ok(prepared)
        })
        .await
        .map_err(crate::compute_error::map)?
}

#[cfg(test)]
#[path = "worker_projection_tests.rs"]
mod tests;
