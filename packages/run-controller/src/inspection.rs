//! 只读上下文检查：冻结Actor输入后调用同一投影器，不创建Run或发布候选。
use crate::runner::{InspectionRevision, InspectionSeed};
use crate::*;

#[cfg(test)]
#[path = "inspection_tests.rs"]
mod tests;

/// 已冻结的统一模型上下文；不是HTTP封包，也不保证之后发送时状态不变。
pub use magumu_session_api::ContextInspection;
/// 可信用户的上下文检查请求，不作为模型工具暴露。
pub use magumu_session_api::ContextInspectionRequest;
/// 不含额外历史副本的物化检查信息。
pub use magumu_session_api::InspectionMaterialization;

pub(crate) async fn inspect(
    client: &crate::coordinator::ActorClient,
    projector: crate::components::context::ContextServiceClient,
    request: ContextInspectionRequest,
) -> Result<ContextInspection> {
    if request
        .draft
        .as_ref()
        .is_some_and(|text| text.len() > 2_097_152)
    {
        return Err(Error::InvalidArguments("临时预览正文超过2MiB".into()));
    }
    for _ in 0..3 {
        let mut seed = client.raw_inspection_seed(request.agent).await?;
        let interface = crate::components::model::interface(&seed.agent.model);
        if client
            .application()
            .provider(&interface)
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?
            .is_none()
        {
            return Err(Error::Model(
                "目标模型能力尚未激活，无法准备检视".into(),
            ));
        }
        let deletions = knowledge_deletions(
            seed.knowledge.as_ref(),
            &seed.session.recovery.project,
            &seed.session.recovery.sources,
        )?;
        let revision = InspectionRevision::capture(&seed.session, false);
        let report = project_copy(
            &client.application(),
            &mut seed,
            &projector,
            request.draft.clone(),
        )
        .await;
        let current = client.raw_inspection_revision(request.agent).await?;
        if unchanged(&seed, &revision, &current)
            && deletions
                == knowledge_deletions(
                    current.knowledge.as_ref(),
                    &current.session.project,
                    &current.session.sources,
                )?
        {
            return report;
        }
    }
    Err(Error::InvalidTransition(
        "上下文持续变化，请稍后重新检视".into(),
    ))
}

/// SQLite墓碑可独立于Actor快照推进，异步计数返回后也必须复核。
fn knowledge_deletions(
    runtime: Option<&crate::knowledge::KnowledgeRuntime>,
    project: &ProjectIdentity,
    sources: &[SourceEntry],
) -> Result<Vec<u64>> {
    let Some(runtime) = runtime.filter(|_| !project.id.is_empty()) else {
        return Ok(Vec::new());
    };
    let mut deleted = Vec::new();
    for entry in sources {
        let source = runtime.source(&entry.reference)?;
        if runtime
            .store
            .source_deleted(&source)
            .map_err(Error::Knowledge)?
        {
            deleted.push(entry.reference.message);
        }
    }
    Ok(deleted)
}
/// 只比较会改变投影的事实；全局sequence会随在途Delta变化，不能据此无限重试。
fn unchanged(
    before: &InspectionSeed,
    revision: &InspectionRevision,
    after: &InspectionSeed<InspectionRevision>,
) -> bool {
    before.agent.revision == after.agent.revision
        && before.thinking == after.thinking
        && before.agent.session == after.agent.session
        && before.agent.workspace == after.agent.workspace
        && before.agent.enabled == after.agent.enabled
        && before.agent.model == after.agent.model
        && revision.context == after.session.context
        && revision.epoch == after.session.epoch
        && revision.project == after.session.project
        && revision.recovery == after.session.recovery
        && revision.operation == after.session.operation
        && revision.message == after.session.message
        && revision.restored == after.session.restored
        && revision.deleted == after.session.deleted
        && before.task == after.task
        && before.lease == after.lease
        && before.run == after.run
        && before.system == after.system
        && before.live == after.live
        && before.tools == after.tools
        && before.builder.limit == after.builder.limit
        && before.builder.output_reserve == after.builder.output_reserve
        && before.builder.margin == after.builder.margin
        && before.durable == after.durable
}
async fn project_copy(
    application: &Application,
    seed: &mut InspectionSeed,
    projector: &crate::components::context::ContextServiceClient,
    draft: Option<String>,
) -> Result<ContextInspection> {
    let mut session = Session {
        messages: std::mem::take(&mut seed.session.messages),
        summaries: std::mem::take(&mut seed.session.summaries),
        recovery: std::mem::take(&mut seed.session.recovery),
        ..seed.session
    };
    let mut warnings = Vec::new();
    if seed.task.is_some() {
        warnings.push(
            "使用当前活动任务；尚未提交的流式正文和在途工具结果不在历史中"
                .into(),
        );
    }
    if !seed.durable {
        warnings.push(
            "存在未确认检查点；实际发送会等待落盘，回收尚不能确定".into(),
        );
    }
    if !seed.agent.enabled {
        warnings
            .push("当前agent已停用；检视不会启用它，也不代表可立即发送".into());
    }
    if session.recovery.project.id.is_empty() {
        // session_workspace会分配带时间/序列的持久域，检视不能冒充分配它。
        warnings.push("会话来源域尚未初始化；缓存身份在真实准备时确定".into());
    }
    let draft_ordinal = draft.as_ref().map(|_| session.messages.len());
    if let Some(draft) = draft {
        session.messages.push(Message::text("user", draft));
        warnings.push(
            "临时user消息仅加入此副本，不创建真实Task，也不保留其来源ID".into(),
        );
    }
    synchronize(&mut session)
        .map_err(|error| Error::Protocol(format!("检视来源：{error:?}")))?;
    if let Some(runtime) = &seed.knowledge
        && !session.recovery.project.id.is_empty()
    {
        for entry in &session.recovery.sources {
            let source = runtime.source(&entry.reference)?;
            if runtime
                .store
                .source_deleted(&source)
                .map_err(Error::Knowledge)?
                && !session
                    .recovery
                    .deleted_sources
                    .contains(&entry.reference.message)
            {
                session
                    .recovery
                    .deleted_sources
                    .push(entry.reference.message);
            }
        }
    }
    let applied = applied_operations(&session);
    if seed.durable && seed.builder.reclaim_opportunity(&session)? {
        session.recovery.rebuild(
            &session.messages,
            session.messages.len(),
            &seed.protection,
            true,
            "inspection_simulation",
        );
    }
    let mut output = ContextInspection {
        context_usage: None,
        agent: seed.agent.id,
        session: session.id,
        model: seed.agent.model.clone(),
        revision: session.context_revision,
        task: seed.task,
        run: seed.run,
        input_budget: seed.builder.budget()?,
        tokens: None,
        request: None,
        instructions: None,
        materialization: None,
        would_apply: applied_operations(&session).saturating_sub(applied),
        would_compress: false,
        problem: None,
        warnings,
    };
    let cache_key = prompt_cache_scope(
        &session.recovery.project.id,
        session.id,
        "conversation",
    );
    // Without pending recovery work, there is no projection retry to feed.
    let may_rebuild = seed.durable && !session.recovery.operations.is_empty();
    let mut session = Some(session);
    for _ in 0..2 {
        let input_session = if may_rebuild {
            session.as_ref().expect("inspection retry input").clone()
        } else {
            session.take().expect("single inspection input")
        };
        let projected = projector
            .project(crate::components::context::Projection {
                role: Some(seed.agent.role.clone()),
                workspace: seed.agent.workspace.clone().into(),
                session: input_session,
                builder: seed.builder.clone(),
                system: seed.system.clone(),
                live: seed.live.clone(),
                tools: seed.tools.clone(),
                model: seed.agent.model.clone(),
            })
            .await
            .map_err(|error| Error::Protocol(format!("检视投影：{error}")))?;
        let projected = match projected {
            Ok(projected) => projected,
            Err(error) => {
                if error == Error::ContextBudgetExceeded {
                    output.would_compress =
                        crate::components::automatic_compression::should_compress(
                            application,
                            seed.compression_context.as_ref(),
                            seed.builder.limit,
                            output.input_budget,
                            true,
                        )
                        .await?;
                }
                output.problem = Some(error);
                return Ok(output);
            }
        };
        if let Some(session) = session.as_mut()
            && projected.materialization.as_ref().is_some_and(|view| {
                view.reason != MaterializationReason::PrefixReplay
            })
        {
            let previous = session.recovery.revision;
            session.recovery.rebuild(
                &session.messages,
                session.messages.len(),
                &seed.protection,
                true,
                "inspection_simulation",
            );
            output.would_apply =
                applied_operations(session).saturating_sub(applied);
            if session.recovery.revision != previous {
                continue;
            }
        }
        output.tokens = Some(projected.tokens);
        output.instructions = projected.instructions;
        if projected.messages.is_empty() {
            output.problem =
                Some(Error::Protocol("上下文投影返回空消息集".into()));
            return Ok(output);
        }
        let fresh_projection =
            projected.materialization.as_ref().is_none_or(|view| {
                view.reason != MaterializationReason::PrefixReplay
            });
        output.would_compress =
            crate::components::automatic_compression::should_compress(
                application,
                seed.compression_context.as_ref(),
                projected.tokens,
                output.input_budget,
                fresh_projection,
            )
            .await?;
        if projected.tokens > output.input_budget {
            output.problem = Some(Error::ContextBudgetExceeded);
            return Ok(output);
        }
        // 原文坐标由物化器冻结，临时输入不能按相似正文寻找。
        let draft_index = projected.materialization.as_ref().and_then(|view| {
            view.entries
                .iter()
                .position(|entry| Some(entry.ordinal) == draft_ordinal)
                .map(|index| view.history_position(index))
        });
        let runtime = projected
            .materialization
            .as_ref()
            .and_then(|view| view.runtime_position());
        output.materialization =
            projected
                .materialization
                .map(|view| InspectionMaterialization {
                    epoch: view.epoch,
                    reason: view.reason,
                });
        output.request = Some(ModelRequest {
            audit: None,
            thinking: seed.thinking.clone(),
            cache_key,
            messages: projected.messages,
            tools: seed.tools.clone(),
            output_limit: seed.output_limit,
        });
        let request = output.request.as_ref().unwrap();
        output.context_usage = Some(crate::ContextUsage::attribute(
            request,
            projected.tokens,
            seed.builder.limit,
            seed.builder.output_reserve,
            seed.builder.budget()?,
            crate::context_usage::UsageLayout {
                materialized: output.materialization.is_some(),
                runtime,
                run: seed.run,
                draft: draft_index,
            },
        )?);
        return Ok(output);
    }
    Err(Error::InvalidTransition("回收模拟期间投影持续变化".into()))
}

fn applied_operations(session: &Session) -> usize {
    session
        .recovery
        .operations
        .iter()
        .filter(|operation| {
            matches!(operation.status, ProjectionStatus::Applied { .. })
        })
        .count()
}
