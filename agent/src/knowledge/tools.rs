//! 模型JSON边缘。服务主体固定来自实时Run，模型参数中没有principal。
use super::*;
use crate::{coordinator::Engine, runner::Authorization};
use serde_json::{Value, json};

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
        let principal = principal(agent, task);
        let output = execute(runtime, &principal, agent, name, args)?;
        self.publish(EventKind::Changed);
        Ok(Authorization::Special(output))
    }
}
fn execute(
    runtime: &KnowledgeRuntime,
    principal: &str,
    agent: &Agent,
    name: &str,
    args: Value,
) -> Result<Value> {
    let action = args["action"].as_str().unwrap_or("read");
    let id = args["id"].as_u64().unwrap_or(0);
    if action == "get" {
        let entry = runtime.store.get(principal, id).map_err(bridge)?;
        check_kind(agent, name, &entry)?;
        return Ok(json!({"entry":entry}));
    }
    if action == "read" {
        let state = args["state"].as_str();
        let entries = runtime
            .store
            .list(principal)
            .map_err(bridge)?
            .into_iter()
            .filter(|entry| check_kind(agent, name, entry).is_ok())
            .filter(|entry| {
                state.is_none_or(|state| format!("{:?}", entry.state).eq_ignore_ascii_case(state))
            })
            .collect::<Vec<_>>();
        return Ok(json!({"entries": entries}));
    }
    let revision = args["revision"].as_u64().unwrap_or(0);
    if matches!(action, "update" | "archive" | "dismiss") {
        let entry = runtime.store.get(principal, id).map_err(bridge)?;
        check_kind(agent, name, &entry)?;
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
            session: Some(note_scope(agent)),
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
    let sources = evidence(runtime, principal, agent, &args)?;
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
pub(super) fn note_scope(agent: &Agent) -> String {
    format!(
        "{}:session:{}",
        owner(&agent.workspace, agent.id),
        agent.session
    )
}
fn check_kind(agent: &Agent, name: &str, entry: &knowledge::Entry) -> Result<()> {
    match (&entry.kind, name) {
        (knowledge::EntryKind::Memory(_), "ctx_memory") => Ok(()),
        (
            knowledge::EntryKind::Note {
                session: Some(session),
                ..
            },
            "ctx_note",
        ) if session == &note_scope(agent) => Ok(()),
        _ => Err(Error::Knowledge(knowledge::Error::Denied)),
    }
}
fn evidence(
    runtime: &KnowledgeRuntime,
    principal: &str,
    agent: &Agent,
    args: &Value,
) -> Result<Vec<knowledge::SourceRef>> {
    if let Some(sources) = args.get("sources") {
        let sources: Vec<knowledge::SourceRef> = serde_json::from_value(sources.clone())?;
        for source in &sources {
            runtime.store.original(principal, source).map_err(bridge)?;
        }
        return Ok(sources);
    }
    let originals = runtime.authority.originals.borrow();
    let source = originals
        .values()
        .filter(|original| original.owner == owner(&agent.workspace, agent.id))
        .max_by_key(|original| {
            runtime
                .agent_source(&original.source)
                .map(|source| source.message)
                .unwrap_or(0)
        })
        .ok_or_else(|| Error::Unknown("无持久化证据来源".into()))?;
    Ok(vec![source.source.clone()])
}
pub(crate) fn specs() -> Vec<ToolSpec> {
    ["ctx_memory", "ctx_note"].into_iter().map(|name| ToolSpec {
        name: name.into(),
        description: "独立项目知识库；write/update/merge需证据，revision为CAS；不接受principal。省略sources使用当前持久化消息".into(),
        input: json!({
            "type":"object", "properties": {
                "action":{"type":"string","enum":["write","update","archive","merge","get","read","dismiss"]},
                "id":{"type":"integer","minimum":1},
                "revision":{"type":"integer","minimum":1},
                "content":{"type":"string","maxLength":262144},
                "category":{"type":"string","enum":["ProjectRules","Architecture","Constraints","ConfigValues","Naming"]},
                "condition":{"type":"object",
                    "properties":{"checker":{"type":"string","minLength":1},
                        "arguments":{"type":"object","additionalProperties":true}},
                    "required":["checker","arguments"],"additionalProperties":false},
                "state":{"type":"string","enum":["active","pending","ready","dismissed","archived"]},
                "sources":{"type":"array","items":{"type":"object"},"maxItems":256},
                "originals":{"type":"array","items":{"type":"object", "properties":{
                    "id":{"type":"integer","minimum":1},"revision":{"type":"integer","minimum":1}
                },"required":["id","revision"],"additionalProperties":false},"minItems":2,"maxItems":100}
            }, "required":["action"], "additionalProperties":false
        }),
        output: json!({"type":"object"}), generation:0,
        permission: Permission::Write, parallel:false,
    }).collect()
}
