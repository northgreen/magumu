//! 当前根的类型化活动目录；正文与冻结版本继续由实体存储拥有。
use super::super::io;
use super::super::query::{budget as check_budget, encoded_size, sql};
use crate::{Result, Snapshot};
use magumu_session_api::{
    MailDelivery, RunState,
    entity_query::{ActiveEntity, ActiveKind as Kind, EntityKey},
    history::{HistoryError, HistoryResult, PageBudget},
};
use rusqlite::{Connection, params};
use serde::Serialize;
use std::collections::{BTreeSet, VecDeque};

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Run => "run",
        Kind::Task => "task",
        Kind::Turn => "turn",
        Kind::InternalExecution => "internal_execution",
        Kind::Agent => "agent",
        Kind::Session => "session",
        Kind::Mail => "mail",
        Kind::Interaction => "interaction",
        Kind::Tool => "tool",
        Kind::Lifecycle => "lifecycle",
        Kind::Pin => "pin",
    }
}

/// 已限制条数和字节的当前根目录，游标签发交由 Query。
pub(in crate::journal::entities) struct Directory {
    pub(in crate::journal::entities) items: Vec<ActiveEntity>,
    pub(in crate::journal::entities) bytes: usize,
    pub(in crate::journal::entities) more: bool,
}

/// 按复合地址续读当前根；跨页一致性由调用者的读取事务持有。
/// 字节预算覆盖各条目的 JSON 编码；单项超额返回明确错误。
pub(in crate::journal::entities) fn directory(
    connection: &Connection,
    kind: Kind,
    after: Option<&EntityKey>,
    budget: PageBudget,
) -> HistoryResult<Directory> {
    check_budget(budget)?;
    let (namespace, owner, key) = after
        .map(|key| {
            (key.namespace.as_str(), key.owner.as_str(), key.key.as_str())
        })
        .unwrap_or(("", "", ""));
    let mut statement = connection
        .prepare(
            "SELECT
           CASE WHEN length(CAST(namespace AS BLOB))<=64
             THEN namespace END,
           CASE WHEN length(CAST(owner AS BLOB))<=20 THEN owner END,
           CASE WHEN length(CAST(k AS BLOB))<=20 THEN k END,
           CASE WHEN length(CAST(state AS BLOB))<=64 THEN state END,
           typeof(namespace)='text'
             AND length(CAST(namespace AS BLOB)) BETWEEN 1 AND 64
             AND typeof(owner)='text'
             AND length(CAST(owner AS BLOB))<=20
             AND typeof(k)='text'
             AND length(CAST(k AS BLOB)) BETWEEN 1 AND 20
             AND (state IS NULL OR (typeof(state)='text'
               AND length(CAST(state AS BLOB))<=64))
         FROM entity_active
         WHERE kind=?1 AND (namespace,owner,k)>(?2,?3,?4)
         ORDER BY namespace,owner,k LIMIT ?5",
        )
        .map_err(sql)?;
    let limit = budget.items as i64 + 1;
    let mut rows = statement
        .query(params![kind_name(kind), namespace, owner, key, limit])
        .map_err(sql)?;
    let mut page = Directory {
        items: vec![],
        bytes: 0,
        more: false,
    };
    while let Some(row) = rows.next().map_err(sql)? {
        if !row.get::<_, bool>(4).map_err(sql)? {
            return Err(HistoryError::StorageCorrupt);
        }
        if page.items.len() == budget.items {
            page.more = true;
            break;
        }
        let entry = ActiveEntity {
            key: EntityKey {
                namespace: row.get(0).map_err(sql)?,
                owner: row.get(1).map_err(sql)?,
                key: row.get(2).map_err(sql)?,
            },
            state: row.get(3).map_err(sql)?,
        };
        let size = encoded_size(&entry, budget.bytes - page.bytes);
        let Ok(size) = size else {
            if page.items.is_empty() {
                return Err(HistoryError::BudgetExceeded);
            }
            page.more = true;
            break;
        };
        page.bytes += size;
        page.items.push(entry);
    }
    Ok(page)
}

pub(in crate::journal::entities) fn put(
    connection: &Connection,
    kind: Kind,
    namespace: &str,
    owner: &str,
    key: &str,
    state: Option<&str>,
) -> Result<()> {
    connection
        .execute(
            "DELETE FROM entity_active
         WHERE kind=?1 AND namespace=?2 AND owner=?3 AND k=?4",
            params![kind_name(kind), namespace, owner, key],
        )
        .map_err(io)?;
    if let Some(state) = state {
        connection
            .execute(
                "INSERT INTO entity_active VALUES(?1,?2,?3,?4,?5)",
                params![kind_name(kind), namespace, owner, key, state],
            )
            .map_err(io)?;
    }
    Ok(())
}

pub(in crate::journal::entities) fn label<T: Serialize>(
    state: &T,
) -> Result<String> {
    // 仅编码强类型状态枚举，正文始终保留借用。
    let encoded = serde_json::to_string(state).map_err(io)?;
    serde_json::from_str(&encoded).map_err(io)
}

pub(in crate::journal::entities) fn run_active(state: &RunState) -> bool {
    match state {
        RunState::Compressing
        | RunState::Queued
        | RunState::Generating
        | RunState::ExecutingTools
        | RunState::AwaitingInput
        | RunState::Cancelling => true,
        RunState::Completed
        | RunState::Cancelled
        | RunState::Failed
        | RunState::Interrupted => false,
    }
}

/// fields 完成实体写入后直接借用强类型字段，保持正文零额外复制。
pub(in crate::journal::entities) fn update(
    connection: &Connection,
    snapshot: &Snapshot,
) -> Result<()> {
    // 这些地址由其他实体关系派生；每次按当前关系重建。
    connection
        .execute(
            "DELETE FROM entity_active WHERE kind IN ('session','pin')",
            [],
        )
        .map_err(io)?;
    for (id, run) in &snapshot.runs {
        let state = label(&run.state)?;
        put(
            connection,
            Kind::Run,
            "run",
            &id.to_string(),
            "state",
            run_active(&run.state).then_some(state.as_str()),
        )?;
    }
    for (kind, namespace) in [
        (Kind::Task, "tasks"),
        (Kind::Turn, "turns"),
        (Kind::InternalExecution, "internal_executions"),
    ] {
        for execution in snapshot.executions().filter(|execution| match kind {
            Kind::Task => snapshot.tasks.contains_key(&execution.id),
            Kind::Turn => snapshot.turns.contains_key(&execution.id),
            _ => snapshot.internal_executions.contains_key(&execution.id),
        }) {
            let state = label(&execution.state)?;
            put(
                connection,
                kind,
                namespace,
                "",
                &execution.id.to_string(),
                (!execution.state.terminal()).then_some(state.as_str()),
            )?;
        }
    }
    agents(connection, snapshot)?;
    pending(connection, snapshot)?;
    pins(connection, snapshot)
}

pub(in crate::journal::entities) fn agent_state(
    enabled: bool,
    busy: bool,
) -> Option<&'static str> {
    match (enabled, busy) {
        (true, false) => Some("enabled"),
        (true, true) => Some("enabled_busy"),
        (false, true) => Some("disabled_busy"),
        (false, false) => None,
    }
}

pub(in crate::journal::entities) fn mail_state(
    delivery: MailDelivery,
) -> Option<&'static str> {
    match delivery {
        MailDelivery::Pending => Some("pending"),
        MailDelivery::Queued { .. } => Some("queued"),
        MailDelivery::Historical
        | MailDelivery::RecipientDestroyed
        | MailDelivery::Delivered { .. } => None,
    }
}

pub(in crate::journal::entities) fn tool_active(state: &str) -> bool {
    matches!(
        state,
        "running"
            | "awaiting_approval"
            | "awaiting_resource"
            | "awaiting_batch"
    )
}

fn agents(connection: &Connection, snapshot: &Snapshot) -> Result<()> {
    for (id, agent) in &snapshot.agents {
        let state = agent_state(agent.enabled, agent.current.is_some());
        put(
            connection,
            Kind::Agent,
            "agents",
            "",
            &id.to_string(),
            state,
        )?;
        if state.is_some() && snapshot.sessions.contains_key(&agent.session) {
            put(
                connection,
                Kind::Session,
                "sessions",
                "",
                &agent.session.to_string(),
                Some("referenced"),
            )?;
        }
    }
    for (id, lifecycle) in &snapshot.agent_lifecycle {
        put(
            connection,
            Kind::Lifecycle,
            "agent_lifecycle",
            "",
            &id.to_string(),
            Some(&label(&lifecycle.stage)?),
        )?;
    }
    Ok(())
}

fn pending(connection: &Connection, snapshot: &Snapshot) -> Result<()> {
    for (ordinal, mail) in snapshot.mail.iter().enumerate() {
        let state = mail_state(mail.delivery);
        put(
            connection,
            Kind::Mail,
            "mail",
            "",
            &format!("{ordinal:020}"),
            state,
        )?;
    }
    for (id, interaction) in &snapshot.interactions {
        let active = interaction.answer.is_none() && !interaction.expired;
        put(
            connection,
            Kind::Interaction,
            "interactions",
            "",
            &id.to_string(),
            active.then_some("pending"),
        )?;
    }
    for (ordinal, tool) in snapshot.tools.iter().enumerate() {
        let active = tool_active(&tool.state);
        put(
            connection,
            Kind::Tool,
            "tools",
            "",
            &format!("{ordinal:020}"),
            active.then_some(tool.state.as_str()),
        )?;
    }
    Ok(())
}

fn pins(connection: &Connection, snapshot: &Snapshot) -> Result<()> {
    let mut work = PinQueue::default();
    pin_roots(snapshot, &mut work);
    while let Some(source) = work.queue.pop_front() {
        match source {
            PinSource::Execution(id) => {
                pin_execution(connection, snapshot, id, &mut work)?;
            }
            PinSource::Run(id) => {
                pin_run(connection, snapshot, id, &mut work)?;
            }
            PinSource::Agent(id) => {
                if let Some(grant) = snapshot.created_agents.get(&id) {
                    pin(
                        connection,
                        "created_agents",
                        id,
                        "creation_authority",
                    )?;
                    work.push(PinSource::Execution(grant.source_execution));
                    work.push(PinSource::Agent(grant.creator));
                }
            }
        }
    }
    Ok(())
}

/// 队列只保存类型化身份；同一依赖在闭包内展开一次。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PinSource {
    Execution(u64),
    Run(u64),
    Agent(u64),
}

#[derive(Default)]
struct PinQueue {
    queue: VecDeque<PinSource>,
    visited: BTreeSet<PinSource>,
}
impl PinQueue {
    fn push(&mut self, source: PinSource) {
        if self.visited.insert(source) {
            self.queue.push_back(source);
        }
    }
}

fn pin_roots(snapshot: &Snapshot, work: &mut PinQueue) {
    for execution in snapshot.executions() {
        if !execution.state.terminal() {
            work.push(PinSource::Execution(execution.id));
        }
    }
    for (run, domain) in &snapshot.subagents {
        if !domain.drained {
            work.push(PinSource::Run(*run));
            work.push(PinSource::Execution(domain.task));
            work.push(PinSource::Agent(domain.agent.id));
        }
    }
    for (id, agent) in &snapshot.agents {
        if agent.enabled || agent.current.is_some() {
            work.push(PinSource::Agent(*id));
            if let Some(current) = agent.current {
                work.push(PinSource::Execution(current));
            }
        }
    }
    for id in snapshot.agent_lifecycle.keys() {
        work.push(PinSource::Agent(*id));
        if let Some(current) = snapshot.subject(*id).and_then(|a| a.current) {
            work.push(PinSource::Execution(current));
        }
    }
}

fn pin_execution(
    connection: &Connection,
    snapshot: &Snapshot,
    id: u64,
    work: &mut PinQueue,
) -> Result<()> {
    let Some(execution) = snapshot.execution(id) else {
        return Ok(());
    };
    if execution.state.terminal() {
        let namespace = if snapshot.tasks.contains_key(&id) {
            "tasks"
        } else if snapshot.turns.contains_key(&id) {
            "turns"
        } else {
            "internal_executions"
        };
        pin(connection, namespace, id, "authority_execution")?;
    }
    if let Some(parent) = snapshot.tasks.get(&id).and_then(|t| t.parent) {
        work.push(PinSource::Execution(parent));
    }
    if let Some(run) = snapshot
        .task_metadata
        .get(&id)
        .and_then(|metadata| metadata.delegated_from)
    {
        work.push(PinSource::Run(run));
    }
    if let Some(link) = snapshot
        .collaboration
        .tasks
        .iter()
        .find(|link| link.task == id)
        && let magumu_session_api::collaboration::Principal::Agent {
            agent,
            run,
        } = &link.author
    {
        work.push(PinSource::Agent(*agent));
        work.push(PinSource::Run(*run));
    }
    for run in execution.handoff_ceilings.keys() {
        work.push(PinSource::Run(*run));
    }
    pin_execution_owner(snapshot, execution, work);
    Ok(())
}

fn pin_execution_owner(
    snapshot: &Snapshot,
    execution: &magumu_session_api::Execution,
    work: &mut PinQueue,
) {
    // 对齐 permission_domains 的当前租约上下文，旧尝试留在磁盘。
    if let Some(agent) = execution.assigned {
        work.push(PinSource::Agent(agent));
        if let Some(run) = execution.attempts.iter().rev().find(|id| {
            snapshot.runs.get(*id).is_some_and(|run| {
                run.agent == agent && run.lease == execution.lease
            })
        }) {
            work.push(PinSource::Run(*run));
        }
    }
    // 内部执行的真实父 Run 由 Domain 持有，drained 只控制根准入。
    if let Some((run, _)) = snapshot
        .subagents
        .iter()
        .find(|(_, domain)| domain.task == execution.id)
    {
        work.push(PinSource::Run(*run));
    }
}

fn pin_run(
    connection: &Connection,
    snapshot: &Snapshot,
    id: u64,
    work: &mut PinQueue,
) -> Result<()> {
    if let Some(domain) = snapshot.subagents.get(&id) {
        pin(connection, "subagents", id, "authority_domain")?;
        work.push(PinSource::Execution(domain.task));
        work.push(PinSource::Agent(domain.agent.id));
        if let Some(parent) = domain.parent_run {
            work.push(PinSource::Run(parent));
        }
        if let Some(owner) = domain.owner_agent {
            work.push(PinSource::Agent(owner));
        }
    }
    let Some(run) = snapshot.runs.get(&id) else {
        return Ok(());
    };
    if !run_active(&run.state) {
        pin(connection, "runs", id, "ancestor_run")?;
    }
    // Run.task 是委派和群任务授权继续追溯 execution 的实际地址。
    work.push(PinSource::Execution(run.task));
    work.push(PinSource::Agent(run.agent));
    Ok(())
}

pub(in crate::journal::entities) fn pin(
    connection: &Connection,
    namespace: &str,
    id: u64,
    state: &str,
) -> Result<()> {
    put(
        connection,
        Kind::Pin,
        namespace,
        "",
        &id.to_string(),
        Some(state),
    )
}

#[cfg(test)]
#[path = "tests/active.rs"]
mod tests;
