//! 模型JSON边缘。服务主体固定来自实时Run，模型参数中没有principal。
use super::*;
use crate::{coordinator::Engine, runner::Authorization};
use serde_json::{Value, json};
#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;

impl Engine {
    pub(crate) fn knowledge_tool(
        &mut self,
        agent: &Agent,
        task: &Task,
        name: &str,
        args: Value,
    ) -> Result<Authorization> {
        let runtime = self
            .knowledge
            .as_ref()
            .ok_or_else(|| Error::Configuration("宿主未装配项目知识库".into()))?;
        runtime.ingest(&self.snapshot)?;
        let principal = if name == "ctx_memory" {
            fact_principal(agent, task)
        } else {
            principal(agent, task)
        };
        let session = &self.snapshot.sessions[&agent.session];
        let scope = note_scope(agent, session);
        let fallback = fallback_source(runtime, session)?;
        let output = execute(runtime, &principal, &scope, fallback, name, args)?;
        self.publish(EventKind::Changed);
        Ok(Authorization::Special(output))
    }
}
fn fallback_source(
    runtime: &KnowledgeRuntime,
    session: &Session,
) -> Result<Option<knowledge::SourceRef>> {
    session
        .recovery
        .sources
        .last()
        .map(|entry| runtime.source(&entry.reference))
        .transpose()
}
fn execute(
    runtime: &KnowledgeRuntime,
    principal: &str,
    scope: &str,
    fallback: Option<knowledge::SourceRef>,
    name: &str,
    args: Value,
) -> Result<Value> {
    let action = args["action"].as_str().unwrap_or("read");
    if action == "get"
        && let Some(ids) = args.get("ids")
    {
        return get_many(runtime, principal, scope, name, ids);
    }
    let id = args["id"].as_u64().unwrap_or(0);
    if matches!(action, "get" | "update" | "archive" | "dismiss") && id == 0 {
        return Err(Error::InvalidArguments("操作需要稳定id".into()));
    }
    if (name == "ctx_note" && matches!(action, "archive" | "merge"))
        || (name == "ctx_memory" && action == "dismiss")
    {
        return Err(Error::InvalidArguments("操作不属于对应知识类型".into()));
    }
    if action == "get" {
        let entry = runtime.store.get(principal, id).map_err(bridge)?;
        check_kind(scope, name, &entry)?;
        return Ok(json!({"entry":entry}));
    }
    if matches!(action, "read" | "list") {
        let offset = args["offset"].as_u64().unwrap_or(0).min(usize::MAX as u64) as usize;
        let limit = args["limit"].as_u64().unwrap_or(25);
        if !(1..=100).contains(&limit) {
            return Err(Error::InvalidArguments("读取limit必须为1..=100".into()));
        }
        let state = args["state"].as_str();
        let entries = runtime
            .store
            .list(principal)
            .map_err(bridge)?
            .into_iter()
            .filter(|entry| check_kind(scope, name, entry).is_ok())
            .filter(|entry| {
                state.is_none_or(|state| format!("{:?}", entry.state).eq_ignore_ascii_case(state))
            })
            .collect::<Vec<_>>();
        let total = entries.len();
        let entries = entries
            .into_iter()
            .skip(offset)
            .take(limit as usize)
            .collect::<Vec<_>>();
        let next = offset.saturating_add(entries.len());
        return Ok(json!({"entries": entries, "total": total,
            "next_offset": if next < total { Some(next) } else { None }}));
    }
    let revision = args["revision"].as_u64().unwrap_or(0);
    if matches!(action, "update" | "archive" | "dismiss") {
        if revision == 0 {
            return Err(Error::InvalidArguments("操作需要预期revision".into()));
        }
        let entry = runtime.store.get(principal, id).map_err(bridge)?;
        check_kind(scope, name, &entry)?;
    }
    if matches!(action, "archive" | "dismiss") {
        let state = if action == "archive" {
            knowledge::EntryState::Archived
        } else {
            knowledge::EntryState::Dismissed
        };
        let entry = runtime
            .store
            .transition(principal, id, revision, state)
            .map_err(bridge)?;
        return Ok(json!({"entry":entry}));
    }
    let kind = if name == "ctx_memory" {
        let category = match args["category"].as_str().unwrap_or("Architecture") {
            "ProjectRules" => knowledge::Category::ProjectRules,
            "Architecture" => knowledge::Category::Architecture,
            "Constraints" => knowledge::Category::Constraints,
            "ConfigValues" => knowledge::Category::ConfigValues,
            "Naming" => knowledge::Category::Naming,
            _ => return Err(Error::InvalidArguments("category".into())),
        };
        knowledge::EntryKind::Memory(category)
    } else {
        knowledge::EntryKind::Note {
            session: Some(scope.into()),
            condition: args
                .get("condition")
                .map(|value| {
                    if let Some(text) = value.as_str() {
                        knowledge::Condition::parse(text).map_err(bridge)?;
                        return Ok(text.to_owned());
                    }
                    let text = serde_json::to_string(value)?;
                    knowledge::Condition::parse(&text).map_err(bridge)?;
                    Ok::<_, Error>(text)
                })
                .transpose()?,
        }
    };
    let sources = evidence(runtime, principal, fallback, &args)?;
    let draft = knowledge::Draft {
        kind,
        content: args["content"].as_str().unwrap_or("").into(),
        sources,
    };
    let entry = match action {
        "write" => runtime.store.write(principal, draft),
        "update" => runtime.store.update(principal, id, revision, draft),
        "merge" => {
            let originals = args["originals"]
                .as_array()
                .ok_or_else(|| Error::InvalidArguments("originals".into()))?
                .iter()
                .map(|value| {
                    Ok((
                        value["id"]
                            .as_u64()
                            .ok_or_else(|| Error::InvalidArguments("id".into()))?,
                        value["revision"]
                            .as_u64()
                            .ok_or_else(|| Error::InvalidArguments("revision".into()))?,
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            runtime.store.merge(principal, originals, draft)
        }
        _ => return Err(Error::InvalidArguments("action".into())),
    }
    .map_err(bridge)?;
    Ok(json!({"entry": entry}))
}

/// 批量读取先验证全部身份和可见性，禁止在错误响应中泄漏部分跨域记录。
fn get_many(
    runtime: &KnowledgeRuntime,
    principal: &str,
    scope: &str,
    name: &str,
    ids: &Value,
) -> Result<Value> {
    let ids = ids
        .as_array()
        .ok_or_else(|| Error::InvalidArguments("ids必须是数组".into()))?;
    if ids.is_empty() || ids.len() > 20 {
        return Err(Error::InvalidArguments("批量读取需要1..=20个id".into()));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut entries = Vec::with_capacity(ids.len());
    for id in ids {
        let id = id
            .as_u64()
            .filter(|id| *id > 0 && seen.insert(*id))
            .ok_or_else(|| Error::InvalidArguments("id须为唯一正整数".into()))?;
        let entry = runtime.store.get(principal, id).map_err(bridge)?;
        check_kind(scope, name, &entry)?;
        entries.push(entry);
    }
    Ok(json!({"entries":entries}))
}
pub(super) fn note_scope(agent: &Agent, session: &Session) -> String {
    format!(
        "{}:session:{}:{}",
        owner(&agent.workspace, agent.id),
        agent.session,
        session.recovery.project.id
    )
}
fn check_kind(scope: &str, name: &str, entry: &knowledge::Entry) -> Result<()> {
    match (&entry.kind, name) {
        (knowledge::EntryKind::Memory(_), "ctx_memory") => Ok(()),
        (
            knowledge::EntryKind::Note {
                session: Some(session),
                ..
            },
            "ctx_note",
        ) if session == scope => Ok(()),
        _ => Err(Error::Knowledge(knowledge::Error::Denied)),
    }
}
fn evidence(
    runtime: &KnowledgeRuntime,
    principal: &str,
    fallback: Option<knowledge::SourceRef>,
    args: &Value,
) -> Result<Vec<knowledge::SourceRef>> {
    if let Some(sources) = args.get("sources") {
        let sources: Vec<knowledge::SourceRef> = serde_json::from_value(sources.clone())?;
        for source in &sources {
            runtime.store.original(principal, source).map_err(bridge)?;
        }
        return Ok(sources);
    }
    let source = fallback.ok_or_else(|| Error::Unknown("当前会话无持久化证据来源".into()))?;
    runtime.store.original(principal, &source).map_err(bridge)?;
    Ok(vec![source])
}
pub(crate) fn specs() -> Vec<ToolSpec> {
    ["ctx_memory", "ctx_note"].into_iter().map(spec).collect()
}

fn spec(name: &str) -> ToolSpec {
    let actions = if name == "ctx_memory" {
        vec!["write", "update", "archive", "merge", "get", "read", "list"]
    } else {
        vec!["write", "update", "get", "read", "dismiss"]
    };
    // 只读是基础能力，实际修改由policy逐action提升为Write并实时复核。
    ToolSpec {
        name: name.into(),
        description: concat!(
            "独立项目知识库；修改需写权限与证据，revision为CAS；",
            "不接受principal。省略sources使用当前会话持久化消息"
        )
        .into(),
        input: json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": actions},
                "id": {"type": "integer", "minimum": 1},
                "ids": {
                    "type":"array", "minItems":1, "maxItems":20,
                    "items":{"type":"integer", "minimum":1}
                },
                "offset":{"type":"integer", "minimum":0},
                "limit":{"type":"integer", "minimum":1, "maximum":100},
                "revision": {"type": "integer", "minimum": 1},
                "content": {"type": "string", "maxLength": 262144},
                "category": {
                    "type": "string",
                    "enum": [
                        "ProjectRules", "Architecture", "Constraints",
                        "ConfigValues", "Naming"
                    ]
                },
                "condition": {
                    "type": "object",
                    "properties": {
                        "checker": {"type": "string", "minLength": 1},
                        "arguments": {
                            "type": "object",
                            "additionalProperties": true
                        }
                    },
                    "required": ["checker", "arguments"],
                    "additionalProperties": false
                },
                "state": {
                    "type": "string",
                    "enum": [
                        "active", "pending", "ready", "dismissed", "archived"
                    ]
                },
                "sources": {
                    "type": "array",
                    "items": {"type": "object"},
                    "maxItems": 256
                },
                "originals": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": {"type": "integer", "minimum": 1},
                            "revision": {"type": "integer", "minimum": 1}
                        },
                        "required": ["id", "revision"],
                        "additionalProperties": false
                    },
                    "minItems": 2,
                    "maxItems": 100
                }
            },
            "required": ["action"],
            "additionalProperties": false
        }),
        output: json!({"type":"object"}),
        generation: 0,
        permission: Permission::Read,
        parallel: false,
    }
}
