//! 权限命令所有者：声明、解析和执行共用同一语法；TUI只注册适配器。
use super::Rule;
use crate::command_syntax::{
    ArgumentKind as K, ArgumentSpec as A, CommandSyntax as S, Entity as E,
    OptionPlacement, OptionSpec, ParsedCommand, Route,
};
use crate::coordinator::ActorClient as Client;
use crate::{ApprovalScope, Command, Error, Id, Result};

/// 权限组件发布的命令目录项，不携带UI或模型提权能力。
#[derive(Clone, composition_compat::ComponentValue)]
#[component_value(name = "agent.permission_command", version = 1)]
pub struct Descriptor {
    /// 包含斜杠的命令名。
    pub name: String,
    /// 中文用途。
    pub description: String,
    /// 解析和补全共用声明。
    pub syntax: S,
}
fn arg(id: &str, kind: K) -> A {
    A::required(id, kind)
}
fn literal(value: &str) -> A {
    arg(value, K::Literal(value.into()))
}
fn raw(id: &str) -> A {
    arg(id, K::RawTail { attachments: false })
}
fn scope() -> Vec<OptionSpec> {
    [
        ("--agent", Some(arg("agentID", K::Entity(E::Agent)))),
        ("--workspace", None),
    ]
    .into_iter()
    .map(|(name, value)| OptionSpec {
        name: name.into(),
        value,
        repeatable: false,
        exclusive_group: Some("scope".into()),
    })
    .collect()
}
/// 唯一命令元数据及语法源，宿主按此登记，禁止TUI另建批准命令语义。
pub fn descriptors() -> Vec<Descriptor> {
    [
        (
            "/yolo",
            "开关自动批准，默认当前agent",
            vec![vec![
                arg(
                    "状态",
                    K::Enum(["on", "off", "status"].map(String::from).to_vec()),
                )
                .optional(),
            ]],
            OptionPlacement::Suffix,
        ),
        (
            "/approve",
            "管理Legacy整份参数JSON自动批准正则",
            vec![
                vec![
                    literal("add"),
                    arg("TOOL", K::Entity(E::Tool)),
                    raw("REGEX"),
                ],
                vec![literal("list").optional()],
                vec![
                    literal("remove"),
                    arg("规则ID", K::Entity(E::ApprovalRule)),
                ],
                vec![literal("clear")],
            ],
            OptionPlacement::Prefix,
        ),
        (
            "/permission",
            "查询、解释或替换统一权限策略",
            vec![
                vec![literal("list").optional()],
                vec![literal("explain")],
                vec![literal("set"), raw("JSON规则")],
                vec![literal("clear")],
            ],
            OptionPlacement::Prefix,
        ),
    ]
    .into_iter()
    .map(|(name, description, routes, placement)| Descriptor {
        name: name.into(),
        description: description.into(),
        syntax: S {
            routes: routes
                .into_iter()
                .map(|arguments| Route {
                    arguments,
                    options: scope(),
                    placement: placement.clone(),
                })
                .collect(),
        },
    })
    .collect()
}
fn value<'a>(parsed: &'a ParsedCommand, id: &str) -> Option<&'a str> {
    parsed
        .arguments
        .iter()
        .find(|arg| arg.id == id)
        .map(|arg| arg.value.as_str())
}
fn selected_scope(
    parsed: &ParsedCommand,
    selected: Option<Id>,
) -> Result<ApprovalScope> {
    if value(parsed, "--workspace").is_some() {
        return Ok(ApprovalScope::Workspace);
    }
    let id = value(parsed, "agentID")
        .map(|id| {
            id.parse::<Id>().map_err(|_| {
                Error::InvalidArguments("--agent需要数字ID".into())
            })
        })
        .transpose()?
        .or(selected)
        .ok_or_else(|| Error::Unknown("当前agent".into()))?;
    Ok(ApprovalScope::Agent(id))
}
/// 仅供可信用户控制服务调用；模型工具目录中没有本入口。
pub async fn execute(
    client: &Client,
    text: &str,
    agent: Option<Id>,
) -> Result<String> {
    let name = text.split_whitespace().next().unwrap_or("");
    let descriptor = descriptors()
        .into_iter()
        .find(|d| d.name == name)
        .ok_or_else(|| Error::InvalidArguments("未知权限命令".into()))?;
    let parsed = descriptor
        .syntax
        .parse(text)
        .map_err(Error::InvalidArguments)?;
    let scope = selected_scope(&parsed, agent)?;
    if let Some(command) = mutation(name, &parsed, scope.clone())? {
        client.command(command).await?;
        return Ok(format!("权限已提交 · {}", scope.label()));
    }
    let snapshot = client.snapshot().await?;
    if let ApprovalScope::Agent(id) = scope
        && !snapshot.agents.contains_key(&id)
    {
        return Err(Error::Unknown("权限范围agent".into()));
    }
    let policy = &snapshot.approval;
    let settings = policy.settings(&scope);
    if name == "/yolo" {
        let enabled = match scope {
            ApprovalScope::Agent(id) => policy.yolo(id),
            ApprovalScope::Workspace => policy.workspace.yolo.unwrap_or(false),
        };
        return Ok(format!(
            "YOLO {} · {} · 修订 {}",
            if enabled { "开启" } else { "关闭" },
            scope.label(),
            policy.revision
        ));
    }
    if name == "/approve" {
        let rows = settings
            .into_iter()
            .flat_map(|s| &s.rules)
            .map(|r| format!("Legacy #{} · {} · {}", r.id, r.tool, r.pattern))
            .collect::<Vec<_>>()
            .join("\n");
        return Ok(format!(
            "自动授权 · {}\n{}",
            scope.label(),
            if rows.is_empty() {
                "无正则规则"
            } else {
                &rows
            }
        ));
    }
    if value(&parsed, "explain").is_some() {
        let rows = policy
            .audit
            .iter()
            .rev()
            .filter(|a| match scope {
                ApprovalScope::Agent(id) => a.agent == id,
                _ => true,
            })
            .take(20)
            .map(|a| {
                format!(
                    "Run #{} · {} · {} · {} · {:?} · revision {}",
                    a.run, a.tool, a.decision, a.source, a.rule, a.revision,
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        return Ok(format!("权限检查 · 修订 {}\n{rows}", policy.revision));
    }
    let rows = settings
        .into_iter()
        .flat_map(|s| &s.permissions)
        .map(|r| format!("{} · {} · {:?}", r.id, r.tool, r.effect))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(format!(
        "权限策略 · {} · 修订 {}\n{rows}",
        scope.label(),
        policy.revision
    ))
}
/// 原生UI可用同一解析器生成可信命令；查询由UI显示现有快照。
pub fn prepare(
    text: &str,
    agent: Option<Id>,
) -> Result<(ApprovalScope, Option<Command>)> {
    let name = text.split_whitespace().next().unwrap_or("");
    let descriptor = descriptors()
        .into_iter()
        .find(|d| d.name == name)
        .ok_or_else(|| Error::InvalidArguments("未知权限命令".into()))?;
    let parsed = descriptor
        .syntax
        .parse(text)
        .map_err(Error::InvalidArguments)?;
    let scope = selected_scope(&parsed, agent)?;
    Ok((scope.clone(), mutation(name, &parsed, scope)?))
}
fn mutation(
    name: &str,
    parsed: &ParsedCommand,
    scope: ApprovalScope,
) -> Result<Option<Command>> {
    let command = if name == "/yolo" {
        match value(parsed, "状态").unwrap_or("status") {
            "on" | "off" => Some(Command::SetYolo {
                scope,
                enabled: value(parsed, "状态") == Some("on"),
            }),
            _ => None,
        }
    } else if name == "/approve" {
        if value(parsed, "add").is_some() {
            Some(Command::AddApprovalRule {
                scope,
                tool: value(parsed, "TOOL").unwrap().into(),
                pattern: value(parsed, "REGEX").unwrap().into(),
            })
        } else if value(parsed, "remove").is_some() {
            let id =
                value(parsed, "规则ID").unwrap().parse().map_err(|_| {
                    Error::InvalidArguments("规则ID须为数字".into())
                })?;
            Some(Command::RemoveApprovalRule { scope, id })
        } else if value(parsed, "clear").is_some() {
            Some(Command::ClearApprovalRules { scope })
        } else {
            None
        }
    } else if value(parsed, "set").is_some() {
        let rules: Vec<Rule> =
            serde_json::from_str(value(parsed, "JSON规则").unwrap())?;
        Some(Command::ReplacePermissions { scope, rules })
    } else if value(parsed, "clear").is_some() {
        Some(Command::ReplacePermissions {
            scope,
            rules: vec![],
        })
    } else {
        None
    };
    Ok(command)
}
