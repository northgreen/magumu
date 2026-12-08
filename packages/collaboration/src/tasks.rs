//! 群任务授权规则；创建、启动、取消及提交交给任务宿主。
use crate::*;
use std::collections::BTreeSet;

/// 创建任务所需的明确领域输入。
#[derive(Clone, Debug, PartialEq)]
pub struct TaskRequest {
    /// 实际调用者。
    pub author: Principal,
    /// 群身份。
    pub group: Id,
    /// 同群来源消息。
    pub source: Id,
    /// 任务正文。
    pub title: String,
    /// 验收条件。
    pub acceptance: String,
    /// 宿主冻结的任务预算。
    pub budget: magumu_session_api::TaskBudget,
    /// 当前群内依赖任务。
    pub dependencies: Vec<Id>,
    /// 明确执行者。
    pub assignee: Option<Id>,
    /// 独立审查者。
    pub reviewer: Option<Id>,
    /// 显式开始许可。
    pub start: bool,
}

/// 宿主核对修订与来源租约后执行的任务决定。
#[derive(Clone, Debug, PartialEq)]
pub enum TaskDecision {
    /// 同群授权通过后的创建请求。
    Create {
        /// 计算时群修订。
        group_revision: u64,
        /// 原消息及其附件身份。
        source: Box<GroupMessage>,
        /// 已核对的任务输入。
        request: Box<TaskRequest>,
    },
    /// 沿原任务状态机提交的控制请求。
    Control {
        /// 群身份。
        group: Id,
        /// 计算时群修订。
        group_revision: u64,
        /// 实际来源；宿主重新核对其租约。
        principal: Principal,
        /// 唯一任务身份。
        task: Id,
        /// 宿主比较交换的任务修订。
        revision: u64,
        /// 明确控制动作；Cancel 始终级联。
        operation: TaskOperation,
    },
}

fn task_member(state: &State, group: Id, agent: Id) -> Result<(), Failure> {
    if !state
        .group(group)?
        .members
        .iter()
        .any(|member| member.agent == agent && effective(member))
    {
        return Err(Failure::UnknownMember { agent });
    }
    Ok(())
}

/// 预检群授权、来源、成员与同群依赖，返回无副作用的创建决定。
pub fn create_task(
    state: &State,
    request: TaskRequest,
) -> Result<TaskDecision, DecisionError> {
    let current = state.require_manager(request.group, &request.author)?;
    let source = state.message(request.group, request.source)?.clone();
    if request.start && request.assignee.is_none() {
        return Err(DecisionError::InvalidArguments(
            "开始任务需要明确执行者".into(),
        ));
    }
    if request.title.trim().is_empty() || request.acceptance.trim().is_empty() {
        return Err(DecisionError::InvalidArguments(
            "群任务需要正文和验收条件".into(),
        ));
    }
    if let Some(agent) = request.assignee {
        task_member(state, request.group, agent)?;
    }
    if let Some(agent) = request.reviewer {
        task_member(state, request.group, agent)?;
        if Some(agent) == request.assignee {
            return Err(DecisionError::InvalidArguments(
                "群任务执行者和独立审查者须不同".into(),
            ));
        }
    }
    for dependency in &request.dependencies {
        if !state
            .tasks
            .iter()
            .any(|link| link.group == request.group && link.task == *dependency)
        {
            return Err(DecisionError::PermissionDenied(
                "依赖任务须属于当前群".into(),
            ));
        }
    }
    Ok(TaskDecision::Create {
        group_revision: current.revision,
        source: Box::new(source),
        request: Box::new(request),
    })
}

/// 预检群任务管理资格；原任务租约与状态由任务宿主核对。
#[allow(clippy::too_many_arguments)]
pub fn control_task(
    state: &State,
    principal: Principal,
    group: Id,
    task: Id,
    revision: u64,
    operation: TaskOperation,
    creator: Option<Option<Id>>,
) -> Result<TaskDecision, DecisionError> {
    let current = state.require_manager(group, &principal)?;
    if !state
        .tasks
        .iter()
        .any(|link| link.group == group && link.task == task)
    {
        return Err(DecisionError::PermissionDenied("任务未关联当前群".into()));
    }
    if let Principal::Agent { agent, .. } = principal
        && creator.is_some_and(|creator| creator != Some(agent))
    {
        return Err(DecisionError::PermissionDenied(
            "模型仅管理自己创建的群任务".into(),
        ));
    }
    match &operation {
        TaskOperation::Assign { agent } => {
            task_member(state, group, *agent)?;
            if state
                .tasks
                .iter()
                .any(|link| link.task == task && link.reviewer == Some(*agent))
            {
                return Err(DecisionError::InvalidArguments(
                    "群任务执行者和独立审查者须不同".into(),
                ));
            }
        }
        TaskOperation::Accept if !matches!(principal, Principal::User) => {
            return Err(DecisionError::PermissionDenied(
                "验收由可信用户完成".into(),
            ));
        }
        _ => {}
    }
    Ok(TaskDecision::Control {
        group,
        group_revision: current.revision,
        principal,
        task,
        revision,
        operation,
    })
}

/// 沿宿主提供的父任务链解析群来源，并终止循环链。
pub fn task_link(
    state: &State,
    mut task: Id,
    mut parent: impl FnMut(Id) -> Option<Id>,
) -> Option<&TaskLink> {
    let mut seen = BTreeSet::new();
    while seen.insert(task) {
        if let Some(link) = state.tasks.iter().find(|link| link.task == task) {
            return Some(link);
        }
        task = parent(task)?;
    }
    None
}
