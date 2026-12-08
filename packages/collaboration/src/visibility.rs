//! 当前成员事实下的来源读取资格。
use crate::*;

/// 宿主解析的单条工作历史来源。
#[derive(Clone, Debug, PartialEq)]
pub struct SourceInput {
    /// 读取主体。
    pub agent: Id,
    /// 来源会话。
    pub session: Id,
    /// 工作历史序号。
    pub ordinal: usize,
    /// 该历史项的真实运行身份。
    pub run: Option<Id>,
    /// 沿任务父链解析的来源群。
    pub task_group: Option<Id>,
    /// 同会话各群来源序号对应的真实运行身份。
    pub origin_runs: Vec<(usize, Option<Id>)>,
}

/// 工作上下文与知识来源共用的实时成员资格规则。
pub fn source_allowed(state: &State, source: &SourceInput) -> bool {
    let principal = Principal::Agent {
        agent: source.agent,
        run: source.run.unwrap_or(0),
    };
    if source.run.is_some()
        && source.task_group.is_some_and(|group| {
            state.require_member(group, &principal).is_err()
        })
    {
        return false;
    }
    state
        .origins
        .iter()
        .filter(|origin| {
            origin.session == source.session
                && (origin.ordinal == source.ordinal
                    || source.run.is_some_and(|run| {
                        source.origin_runs.iter().any(
                            |(ordinal, origin_run)| {
                                *ordinal == origin.ordinal
                                    && *origin_run == Some(run)
                            },
                        )
                    }))
        })
        .all(|origin| state.require_member(origin.group, &principal).is_ok())
}

/// 同群任务优先，随后从真实运行绑定的历史序号反查传播原因。
pub fn cause(
    state: &State,
    group: Id,
    task_source: Option<(Id, Id)>,
    mut origin_matches_run: impl FnMut(Id, usize) -> bool,
) -> Option<Id> {
    if let Some((task_group, source)) = task_source
        && task_group == group
    {
        return Some(source);
    }
    state
        .origins
        .iter()
        .rev()
        .find(|origin| {
            origin.group == group
                && origin_matches_run(origin.session, origin.ordinal)
        })
        .map(|origin| origin.message)
}
