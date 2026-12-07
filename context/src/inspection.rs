//! 冻结副本上的只读检视；宿主负责前后事实和知识墓碑的重新核验。
use crate::*;

/// 宿主取得的同一时点检视输入。
pub struct InspectionInput<'a> {
    /// 已授权的会话原文。
    pub session: &'a Session,
    /// 当前请求预算。
    pub builder: &'a ContextBuilder,
    /// 已冻结指令。
    pub system: &'a PromptInstructions,
    /// 当前运行数据。
    pub live: &'a str,
    /// 权限过滤后的工具声明。
    pub tools: &'a [ToolSpec],
    /// 实际模型别名。
    pub model: &'a str,
    /// 最新已核验的知识墓碑。
    pub deleted_sources: &'a [u64],
    /// 已确认落盘的原文数量。
    pub durable_messages: usize,
    /// 恢复窗口与工具保留策略。
    pub protection: &'a ProjectionProtection,
    /// 当前真实 Run；未来 Run 保持未知。
    pub run: Option<Id>,
    /// 只追加在副本上的临时用户消息。
    pub draft: Option<String>,
}

/// 检视算法结果，宿主补充 Agent、Run、任务和界面说明。
pub struct InspectionProjection {
    /// 同一冻结副本生成的候选。
    pub candidate: Option<Candidate>,
    /// 可用于用量归因的结构位置。
    pub layout: UsageLayout,
    /// 副本里模拟应用的回收数量。
    pub would_apply: usize,
    /// 真实发送前可能需要摘要。
    pub would_compress: bool,
    /// 生成候选失败的领域原因。
    pub problem: Option<Failure>,
}

/// 副本准备最多重试一次回收，原始会话保持完整。
pub async fn inspect_copy(
    input: InspectionInput<'_>,
    model: &dyn ContextModel,
) -> Result<InspectionProjection> {
    if input
        .draft
        .as_ref()
        .is_some_and(|text| text.len() > 2_097_152)
    {
        return Err(Failure::InvalidArguments("临时预览正文超过2MiB".into()));
    }
    let mut session = input.session.clone();
    let draft_ordinal = input.draft.as_ref().map(|_| session.messages.len());
    if let Some(draft) = input.draft {
        session.messages.push(Message::text("user", draft));
    }
    session.synchronize_context()?;
    for source in input.deleted_sources {
        if !session.recovery.deleted_sources.contains(source) {
            session.recovery.deleted_sources.push(*source);
        }
    }
    let applied = applied_operations(&session);
    if input.builder.reclaim_opportunity(&session)? {
        rebuild_copy(&mut session, input.durable_messages, input.protection);
    }
    for _ in 0..2 {
        let candidate = match prepare(
            PrepareInput {
                session: &session,
                builder: input.builder,
                system: input.system,
                live: input.live,
                tools: input.tools,
                model: input.model,
            },
            model,
        )
        .await
        {
            Ok(candidate) => candidate,
            Err(error) => {
                return Ok(InspectionProjection {
                    candidate: None,
                    layout: UsageLayout::default(),
                    would_apply: applied_operations(&session)
                        .saturating_sub(applied),
                    would_compress: error == Failure::ContextBudgetExceeded,
                    problem: Some(error),
                });
            }
        };
        if candidate.projection.materialization.reason
            != MaterializationReason::PrefixReplay
        {
            let revision = session.recovery.revision;
            rebuild_copy(
                &mut session,
                input.durable_messages,
                input.protection,
            );
            if session.recovery.revision != revision {
                continue;
            }
        }
        let view = &candidate.projection.materialization;
        let draft = view
            .entries
            .iter()
            .position(|entry| Some(entry.ordinal) == draft_ordinal)
            .map(|index| index + 3);
        let budget = input.builder.budget()?;
        let would_compress = candidate.projection.tokens
            > budget - budget.div_ceil(5)
            && view.reason != MaterializationReason::PrefixReplay;
        return Ok(InspectionProjection {
            layout: UsageLayout {
                materialized: true,
                runtime: candidate.projection.messages.len().checked_sub(1),
                run: input.run,
                draft,
            },
            candidate: Some(candidate),
            would_apply: applied_operations(&session).saturating_sub(applied),
            would_compress,
            problem: None,
        });
    }
    Err(Failure::InvalidTransition(
        "回收模拟期间投影持续变化".into(),
    ))
}

fn rebuild_copy(
    session: &mut Session,
    durable_messages: usize,
    protection: &ProjectionProtection,
) {
    session.recovery.rebuild(
        &session.messages,
        durable_messages.min(session.messages.len()),
        protection,
        true,
        "inspection_simulation",
    );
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
