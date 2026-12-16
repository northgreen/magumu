//! 完整拥有型Prepared在共享compute中复制投影输入；业务提交仍归Actor。
use super::*;
use crate::components::context::{Projection, WindowProjection};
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
            frozen,
            session,
            window,
            cold_fold,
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
            window.heap(),
            cold_fold.heap(),
            frozen
                .as_ref()
                .map_or(0, |frozen| frozen.project.capacity()),
            system.heap(),
            live.heap(),
            model_name.heap(),
        ])
    }
}

pub(in crate::runner) async fn prepare(
    compute: ComputePool,
    prepared: Prepared,
) -> Result<(Prepared, PreparedProjection)> {
    prepare_with(compute, prepared, || {}).await
}

async fn prepare_with(
    compute: ComputePool,
    mut prepared: Prepared,
    before: impl FnOnce() + Send + 'static,
) -> Result<(Prepared, PreparedProjection)> {
    fn assert_send<T: Send + 'static>() {}
    assert_send::<Prepared>();
    let bytes = prepared
        .frozen
        .as_ref()
        .and_then(|view| view.rejected_projection_bytes)
        .unwrap_or_else(|| crate::compute_payload::capacity(&prepared));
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
                let input = match (&prepared.window, &prepared.session) {
                    (Some(window), None) => {
                        let mut work = window.clone();
                        if prepared.cold_fold.is_some()
                            && let Some(domain) = &prepared.replay_domain
                        {
                            for segment in &mut work.segments {
                                crate::model_selection::failover::discard_foreign_replay(&mut segment.messages, domain);
                            }
                        }
                        PreparedProjection::Window(Box::new(WindowProjection {
                            role: Some(prepared.role.clone()),
                            workspace: prepared.workspace.clone(),
                            work,
                            cold_fold: prepared.cold_fold.clone(),
                            replay_domain: prepared.replay_domain.clone(),
                            builder: prepared.builder.clone(),
                            system: prepared.system.clone(),
                            live: prepared.live.clone(),
                            tools,
                            model: prepared.model_name.clone(),
                        }))
                    }
                    (None, Some(session)) => {
                        PreparedProjection::Full(Box::new(Projection {
                            role: Some(prepared.role.clone()),
                            workspace: prepared.workspace.clone(),
                            session: projection_session(
                                session,
                                prepared.replay_domain.as_deref(),
                            ),
                            builder: prepared.builder.clone(),
                            system: prepared.system.clone(),
                            live: prepared.live.clone(),
                            tools,
                            model: prepared.model_name.clone(),
                        }))
                    }
                    _ => {
                        return Err(Error::Protocol(
                            "上下文工作集必须恰好选择一种输入".into(),
                        ));
                    }
                };
                Ok((prepared, input))
            }
        })
        .await
        .map_err(crate::compute_error::map)?
}

pub(in crate::runner) enum PreparedProjection {
    Window(Box<WindowProjection>),
    /// TODO(source-window-rebuild)：冷启动及摘要仍使用完整投影合同。
    Full(Box<Projection>),
}

pub(super) async fn project(
    application: &Application,
    input: PreparedProjection,
) -> Result<crate::components::context::Projected> {
    match input {
        PreparedProjection::Window(input) => {
            crate::components::context::project_window(application, *input)
                .await
        }
        PreparedProjection::Full(input) => {
            crate::components::context::project(application, *input).await
        }
    }
}

/// 从实际请求的工具配对提取知识身份；窗口只提供实际加载来源的注解。
pub(super) fn visible_entries(
    prepared: &Prepared,
    messages: &[Message],
) -> Result<Vec<magumu_knowledge::Entry>> {
    let Some(window) = prepared.window.as_ref() else {
        return Ok(crate::knowledge::visible_entries(
            messages,
            prepared.full_session()?,
        ));
    };
    #[derive(serde::Deserialize)]
    struct Entries {
        #[serde(default)]
        entry: Option<magumu_knowledge::Entry>,
        #[serde(default)]
        entries: Vec<magumu_knowledge::Entry>,
    }
    #[derive(serde::Deserialize)]
    struct ToolResult {
        ok: bool,
        result: Option<Entries>,
    }
    let mut calls = std::collections::BTreeSet::new();
    let mut visible = std::collections::BTreeMap::new();
    for message in messages {
        if message.role == "assistant" {
            for call in &message.calls {
                if matches!(
                    call.name.as_str(),
                    "ctx_search" | "ctx_memory" | "ctx_note"
                ) {
                    calls.insert((message.run, call.id.clone()));
                }
            }
        }
        if message.role != "tool" {
            continue;
        }
        let Some(id) = &message.call_id else {
            continue;
        };
        if !calls.remove(&(message.run, id.clone())) {
            continue;
        }
        let mut text = message.content.as_str();
        if serde_json::from_str::<ToolResult>(text).is_err() {
            let matches: Vec<_> = window
                .segments
                .iter()
                .flat_map(|segment| {
                    segment.messages.iter().zip(&segment.sources)
                })
                .filter(|(original, _)| {
                    original.role == "tool"
                        && original.run == message.run
                        && original.call_id.as_ref() == Some(id)
                })
                .collect();
            let [(original, source)] = matches.as_slice() else {
                continue;
            };
            if original.run.is_none() {
                continue;
            }
            let prefix = format!(
                "[source session={} message={} ordinal={}]\n",
                source.reference.session,
                source.reference.message,
                source.ordinal,
            );
            let Some(stripped) = text.strip_prefix(&prefix) else {
                continue;
            };
            text = stripped;
        }
        let Ok(result) = serde_json::from_str::<ToolResult>(text) else {
            continue;
        };
        if !result.ok {
            continue;
        }
        if let Some(entries) = result.result {
            for entry in entries.entry.into_iter().chain(entries.entries) {
                visible.insert(entry.id, entry);
            }
        }
    }
    Ok(visible.into_values().collect())
}

/// 用量归因只把已冻结的模型请求交给计算域。
pub(super) async fn attribute_usage(
    compute: ComputePool,
    mut prepared: Prepared,
    tokens: usize,
    materialized: bool,
    runtime: Option<usize>,
    run: crate::Id,
) -> Result<Prepared> {
    let capacity = prepared.builder.limit;
    let reserve = prepared.builder.output_reserve;
    let budget = prepared.builder.budget()?;
    let mut request = prepared.request;
    let tools = magumu_tools_provider::object::project(&request.tools);
    let original_tools = std::mem::replace(&mut request.tools, tools);
    let bytes = crate::compute_payload::capacity(&request);
    let (mut request, usage) = compute
        .run(bytes, move || {
            let usage = crate::ContextUsage::attribute(
                &request,
                tokens,
                capacity,
                reserve,
                budget,
                crate::context_usage::UsageLayout {
                    materialized,
                    runtime,
                    run: Some(run),
                    draft: None,
                },
            )?;
            Ok::<_, Error>((request, usage))
        })
        .await
        .map_err(crate::compute_error::map)??;
    request.tools = original_tools;
    prepared.request = request;
    prepared.context_usage = Some(usage);
    Ok(prepared)
}

#[cfg(test)]
#[path = "worker_projection_tests.rs"]
mod tests;
