//! 只读上下文检查：冻结Actor输入后调用同一投影器，不创建Run或发布候选。
use crate::runner::InspectionSeed;
use crate::*;
use composition_compat::ComponentValue;

#[cfg(test)]
#[path = "inspection_tests.rs"]
mod tests;

/// 可信用户的上下文检查请求，不作为模型工具暴露。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "agent.context_inspection_request", version = 1)]
pub struct ContextInspectionRequest {
    /// 需要检查的Agent。
    pub agent: Id,
    /// 可选临时user正文，只追加在副本中，不创建或修改任务。
    pub draft: Option<String>,
}
/// 不含额外历史副本的物化检查信息。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(
    name = "agent.context_inspection_materialization",
    version = 1
)]
pub struct InspectionMaterialization {
    /// 如果真正提交该候选，会采用的代次。
    pub epoch: u64,
    /// 本次投影决策。
    pub reason: MaterializationReason,
}
/// 已冻结的统一模型上下文；不是HTTP封包，也不保证之后发送时状态不变。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "agent.context_inspection", version = 2)]
pub struct ContextInspection {
    /// 同一候选的预算分项；无法构造请求时为None，分项明确是估算值。
    pub context_usage: Option<crate::ContextUsage>,
    /// 原始目标Agent。
    pub agent: Id,
    /// 当前会话，不分配新Session。
    pub session: Id,
    /// 实际模型别名。
    pub model: String,
    /// 冻结的会话修订。
    pub revision: u64,
    /// 已存在的活动任务；None表示未来任务尚未创建。
    pub task: Option<Id>,
    /// 已存在的活动Run，不能用旧Run冒充未来Run。
    pub run: Option<Id>,
    /// 输入硬预算，不扣除供应商缓存命中量。
    pub input_budget: usize,
    /// 成功投影后的完整输入计数；无法投影时为None。
    pub tokens: Option<usize>,
    /// 实际可发送候选；需要摘要或输入错误时为None，不伪造空上下文。
    pub request: Option<ModelRequest>,
    /// 同一次投影冻结的指令清单。
    pub instructions: Option<crate::instructions::InstructionInventory>,
    /// 只读候选的代次和原因，不代表已经提交。
    pub materialization: Option<InspectionMaterialization>,
    /// 副本中模拟的回收数量，实际会话账本不变。
    pub would_apply: usize,
    /// 真实发送前是否可能先生成摘要；本检查不会执行它。
    pub would_compress: bool,
    /// 无法得到可发送候选的明确业务错误。
    pub problem: Option<Error>,
    /// 未知未来身份、未确认落盘和在途回复等边界说明。
    pub warnings: Vec<String>,
}

pub(crate) async fn inspect(
    client: &Client,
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
        let seed = client.raw_inspection_seed(request.agent).await?;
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
        let deletions = knowledge_deletions(&seed)?;
        let report =
            project_copy(&seed, &projector, request.draft.clone()).await?;
        let current = client.raw_inspection_seed(request.agent).await?;
        if unchanged(&seed, &current)
            && deletions == knowledge_deletions(&current)?
        {
            return Ok(report);
        }
    }
    Err(Error::InvalidTransition(
        "上下文持续变化，请稍后重新检视".into(),
    ))
}

/// SQLite墓碑可独立于Actor快照推进，异步计数返回后也必须复核。
fn knowledge_deletions(seed: &InspectionSeed) -> Result<Vec<u64>> {
    let Some(runtime) = &seed.knowledge else {
        return Ok(Vec::new());
    };
    if seed.session.recovery.project.id.is_empty() {
        return Ok(Vec::new());
    }
    let mut deleted = Vec::new();
    for entry in &seed.session.recovery.sources {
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
fn unchanged(before: &InspectionSeed, after: &InspectionSeed) -> bool {
    before.agent.revision == after.agent.revision
        && before.thinking == after.thinking
        && before.agent.session == after.agent.session
        && before.agent.workspace == after.agent.workspace
        && before.agent.enabled == after.agent.enabled
        && before.agent.model == after.agent.model
        && before.session.context_revision == after.session.context_revision
        && before.session.recovery.materialization_epoch
            == after.session.recovery.materialization_epoch
        && before.session.recovery.project == after.session.recovery.project
        && before.session.recovery.revision == after.session.recovery.revision
        && before.session.recovery.next_operation
            == after.session.recovery.next_operation
        && before.session.recovery.next_message
            == after.session.recovery.next_message
        && before.session.recovery.restored == after.session.recovery.restored
        && before.session.recovery.deleted_sources
            == after.session.recovery.deleted_sources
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
    seed: &InspectionSeed,
    projector: &crate::components::context::ContextServiceClient,
    draft: Option<String>,
) -> Result<ContextInspection> {
    let mut session = seed.session.clone();
    let mut warnings =
        vec!["只读快照；实际发送前仍会重新检查规则、权限和预算".into()];
    if seed.task.is_none() {
        warnings.push(
            "当前无活动任务；未来Task/lease/Run ID尚未创建，不猜测其值".into(),
        );
    } else {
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
        revision: seed.session.context_revision,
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
    for _ in 0..2 {
        let projected = projector
            .project(crate::components::context::Projection {
                role: Some(seed.agent.role.clone()),
                workspace: seed.agent.workspace.clone().into(),
                session: session.clone(),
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
                output.would_compress = error == Error::ContextBudgetExceeded;
                output.problem = Some(error);
                return Ok(output);
            }
        };
        if seed.durable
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
                applied_operations(&session).saturating_sub(applied);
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
        if projected.tokens > output.input_budget {
            output.problem = Some(Error::ContextBudgetExceeded);
            output.would_compress = true;
            return Ok(output);
        }
        output.would_compress = projected.tokens > output.input_budget * 4 / 5
            && projected.materialization.as_ref().is_none_or(|view| {
                view.reason != MaterializationReason::PrefixReplay
            });
        // 原文坐标由物化器冻结，临时输入不能按相似正文寻找。
        let draft_index = projected.materialization.as_ref().and_then(|view| {
            view.entries
                .iter()
                .position(|entry| Some(entry.ordinal) == draft_ordinal)
                .map(|index| index + 3)
        });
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
            cache_key: prompt_cache_scope(
                &session.recovery.project.id,
                session.id,
                "conversation",
            ),
            messages: projected.messages,
            tools: seed.tools.clone(),
            output_limit: seed.output_limit,
        });
        let request = output.request.as_ref().unwrap();
        let runtime = output
            .materialization
            .as_ref()
            .and_then(|_| request.messages.len().checked_sub(1));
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
        ));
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
