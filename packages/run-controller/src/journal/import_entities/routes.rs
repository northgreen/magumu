//! 与 entities/fields 逐项对应的磁盘路由。
use super::{Result, Route, io};

pub(super) enum Action {
    Object(Route),
    Array(Route),
    Leaf(String, String, String),
    Head(bool),
    SessionId(String),
    RunId(String),
    Materialized(String),
    Inline(Route),
}

pub(super) const ROOT_SCALARS: &[&str] = &[
    "thinking",
    "approval",
    "default_model",
    "default_model_source",
];
// 前四项为可缺省标量，其余项对应 Snapshot 的必需字段。
pub(super) const ROOT: &[&str] = &[
    "thinking",
    "approval",
    "default_model",
    "default_model_source",
    "sequence",
    "next_id",
    "agents",
    "tasks",
    "sessions",
    "runs",
    "interactions",
    "mail",
    "tools",
    "roles",
    "notices",
];
pub(super) const SESSION: &[&str] = &[
    "id",
    "context_tokens",
    "context_revision",
    "messages",
    "summaries",
    "recovery",
];
pub(super) const RUN: &[&str] = &[
    "id",
    "agent",
    "task",
    "subject",
    "lease",
    "state",
    "prompt",
    "text",
    "error",
    "steps",
    "input_tokens",
    "output_tokens",
    "tools",
    "requests",
];
pub(super) const RECOVERY: &[&str] = &[
    "tool_selection",
    "materialization_epoch",
    "project",
    "next_message",
    "next_operation",
    "revision",
    "stats",
    "historian_generation",
    "deleted_sources",
    "knowledge_publications",
    "sources",
    "operations",
    "restored",
    "compartments",
    "materialized",
];
pub(super) const MATERIALIZED: &[&str] = &[
    "format_version",
    "system",
    "epoch",
    "model",
    "project",
    "system_digest",
    "tools_digest",
    "selection_digest",
    "budget",
    "source_count",
    "source_digest",
    "visibility_digest",
    "summaries_digest",
    "summaries_count",
    "compartments_count",
    "baseline_summaries_count",
    "baseline_compartments_count",
    "m0",
    "m1",
    "last_used_ms",
    "folded_tokens",
    "reason",
    "entries",
    "runtime",
];

pub(super) fn fields(route: &Route) -> &'static [&'static str] {
    match route {
        Route::Root => ROOT,
        Route::Session(_) => SESSION,
        Route::Run(_) => RUN,
        Route::Recovery(_) => RECOVERY,
        Route::Materialized(_) => MATERIALIZED,
        _ => &[],
    }
}

pub(super) fn action(route: &Route, key: &str, ordinal: u64) -> Result<Action> {
    match route {
        Route::Root => root(key),
        Route::Map(namespace, numeric) => {
            let key = if *numeric {
                id(key)?.to_string()
            } else {
                serde_json::to_string(key).map_err(io)?
            };
            Ok(leaf(namespace, "", &key))
        }
        Route::List(namespace, owner) => {
            Ok(leaf(namespace, owner, &format!("{ordinal:020}")))
        }
        Route::Sessions => {
            Ok(Action::Object(Route::Session(id(key)?.to_string())))
        }
        Route::Runs => Ok(Action::Object(Route::Run(id(key)?.to_string()))),
        Route::Session(owner) => session(owner, key),
        Route::Run(owner) => run(owner, key),
        Route::Recovery(owner) => recovery(owner, key),
        Route::Materialized(owner) => materialized(owner, key),
        Route::Collaboration => collaboration(key),
        Route::Skip => Ok(Action::Inline(Route::Skip)),
        Route::Opaque => Ok(Action::Inline(Route::Opaque)),
    }
}

fn root(key: &str) -> Result<Action> {
    let namespace = match key {
        "agent_lifecycle" => "agent_lifecycle",
        "workspace_failures" => "workspace_failures",
        "workspace_recoveries" => "workspace_recoveries",
        "retired_agents" => "retired_agents",
        "created_agents" => "created_agents",
        "task_metadata" => "task_metadata",
        "internal_executions" => "internal_executions",
        "turns" => "turns",
        "agent_thinking" => "agent_thinking",
        "run_sessions" => "run_sessions",
        "subagents" => "subagents",
        "resources" => "resources",
        "agents" => "agents",
        "tasks" => "tasks",
        "interactions" => "interactions",
        "model_selections" => "model_selections",
        "roles" => "roles",
        "model_metadata" => "model_metadata",
        "dedicated_roles" => return Ok(list("dedicated_roles", "")),
        "supervisors" => return Ok(list("supervisors", "")),
        "interjections" => return Ok(list("interjections", "")),
        "capability_grants" => return Ok(list("capability_grants", "")),
        "mail" => return Ok(list("mail", "")),
        "tools" => return Ok(list("tools", "")),
        "notices" => return Ok(list("notices", "")),
        "catalog" => return Ok(list("catalog", "")),
        "lua_tools" => return Ok(list("lua_tools", "")),
        "sequence" => return Ok(Action::Head(true)),
        "next_id" => return Ok(Action::Head(false)),
        "sessions" => return Ok(Action::Object(Route::Sessions)),
        "runs" => return Ok(Action::Object(Route::Runs)),
        "collaboration" => return Ok(Action::Object(Route::Collaboration)),
        "components" | "scheduling" | "tool_selections" => {
            return Ok(Action::Inline(Route::Skip));
        }
        key if ROOT_SCALARS.contains(&key) => {
            return Ok(leaf("snapshot", "", key));
        }
        _ => return Err(io(format!("unknown Snapshot field {key:?}"))),
    };
    Ok(Action::Object(Route::Map(
        namespace,
        !matches!(namespace, "roles" | "model_metadata"),
    )))
}

fn session(owner: &str, key: &str) -> Result<Action> {
    match key {
        "id" => Ok(Action::SessionId(owner.into())),
        "context_tokens" | "context_revision" => {
            Ok(leaf("session", owner, key))
        }
        "messages" => Ok(list("session.messages", owner)),
        "summaries" => Ok(list("session.summaries", owner)),
        "recovery" => Ok(Action::Object(Route::Recovery(owner.into()))),
        _ => Err(io(format!("unknown Session field {key:?}"))),
    }
}

fn run(owner: &str, key: &str) -> Result<Action> {
    match key {
        "id" => Ok(Action::RunId(owner.into())),
        "tools" => Ok(list("run.tools", owner)),
        "requests" => Ok(list("run.requests", owner)),
        key if RUN.contains(&key) => Ok(leaf("run", owner, key)),
        _ => Err(io(format!("unknown Run field {key:?}"))),
    }
}

fn recovery(owner: &str, key: &str) -> Result<Action> {
    match key {
        "materialized" => Ok(Action::Materialized(owner.into())),
        key if RECOVERY[..8].contains(&key) => Ok(leaf("recovery", owner, key)),
        key if RECOVERY[8..14].contains(&key) => {
            Ok(list(&format!("recovery.{key}"), owner))
        }
        _ => Err(io(format!("unknown RecoveryState field {key:?}"))),
    }
}

fn materialized(owner: &str, key: &str) -> Result<Action> {
    match key {
        "entries" | "runtime" => {
            Ok(list(&format!("materialized.{key}"), owner))
        }
        key if MATERIALIZED.contains(&key) => {
            Ok(leaf("materialized", owner, key))
        }
        _ => Err(io(format!("unknown materialized field {key:?}"))),
    }
}

fn collaboration(key: &str) -> Result<Action> {
    match key {
        "routes" | "tasks" | "groups" | "messages" | "origins" => {
            Ok(list(&format!("collaboration.{key}"), ""))
        }
        _ => Err(io(format!("unknown collaboration field {key:?}"))),
    }
}

fn leaf(namespace: &str, owner: &str, key: &str) -> Action {
    Action::Leaf(namespace.into(), owner.into(), key.into())
}

fn list(namespace: &str, owner: &str) -> Action {
    Action::Array(Route::List(namespace.into(), owner.into()))
}

fn id(key: &str) -> Result<u64> {
    key.parse::<u64>()
        .map_err(|_| io("invalid numeric map key"))
}
