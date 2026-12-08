//! MCP用户命令与服务器补全共用已声明目录，不赋予模型管理权限。
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, ObjectRef, component_interface,
};
use magumu_mcp_protocol::service::McpServiceClient;
use magumu_tui::{
    SlashCommand,
    command_syntax::{
        ArgumentKind, ArgumentSpec, CommandSyntax, Entity, Route,
    },
    components::command_registry as registry,
};
use std::{collections::BTreeMap, rc::Rc};
#[cfg(test)]
#[path = "external_tests.rs"]
mod external_tests;

#[derive(composition_host::Component)]
#[component(initialize = activate)]
struct Commands {
    #[input]
    client: magumu_session_api::Client,
    #[inject]
    mcp: McpServiceClient,
    #[inject]
    registry: registry::CommandControlClient,
}
#[component_interface(namespace = "app", name = "mcp_commands", version = 1)]
impl Commands {
    /// 查询注册就绪，无远端请求。
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}
struct Handler {
    client: magumu_session_api::Client,
    mcp: McpServiceClient,
}
#[component_interface(namespace = "ui", name = "command_handler", version = 2)]
impl Handler {
    /// 显式服务器连接、目录批准、撤销、资源与提示词选择。
    pub async fn invoke(
        &self,
        request: registry::Invocation,
    ) -> composition_compat::Result<
        magumu_run_controller::Result<registry::Execution>,
    > {
        let tokens = magumu_tui::command_syntax::tokenize(&request.text);
        let args: Vec<_> =
            tokens.iter().map(|token| token.value.as_str()).collect();
        let invalid =
            || magumu_run_controller::Error::InvalidArguments(syntax().usage());
        let output = match args.as_slice() {
            ["/mcp", "group", server] => self.mcp.group((*server).into()).await?.map(|revision| {
                format!(
                    "候选能力 {} revision={revision}；\
                    显式group-approve后才发布",
                    magumu_mcp_protocol::identity::group_name(server)
                )
            }),
            ["/mcp", "group-approve", server, revision] => match revision.parse::<u64>() {
                Ok(revision) => self
                    .client
                    .command(magumu_run_controller::Command::ApproveCapability {
                        name: magumu_mcp_protocol::identity::group_name(server),
                        revision,
                    })
                    .await
                    .map(|_| "能力批准已通过Journal确认".into()),
                Err(_) => Err(invalid()),
            },
            ["/mcp", "group-revoke", server] => self
                .client
                .command(magumu_run_controller::Command::RevokeCapability {
                    name: magumu_mcp_protocol::identity::group_name(server),
                })
                .await
                .map(|_| "能力撤销已通过Journal确认".into()),
            ["/mcp", "login", server] => self.mcp.login((*server).into()).await?.map(|url| {
                format!("在浏览器手动打开以下授权地址，再执行/mcp authorize {server}。\n{url}")
            }),
            ["/mcp", "authorize", server] => self
                .mcp
                .authorize((*server).into())
                .await?
                .map(|()| "OAuth授权完成，可显式open服务器".into()),
            ["/mcp", "logout", server] => self
                .mcp
                .logout((*server).into())
                .await?
                .map(|()| "OAuth授权已撤回，工具与凭据已回收".into()),
            ["/mcp", "load", server, path] => {
                match super::declarations::load((*path).into()).await {
                    Ok(declaration) => self
                        .mcp
                        .load((*server).into(), declaration)
                        .await?
                        .map(tools),
                    Err(error) => Err(error),
                }
            }
            ["/mcp", "save", server, path] => match self.mcp.declaration((*server).into()).await? {
                Ok(declaration) => super::declarations::save((*path).into(), declaration)
                    .await
                    .map(|()| "MCP声明已保存，凭据仅含环境引用".into()),
                Err(error) => Err(error),
            },
            ["/mcp", "list"] => Ok(format!(
                "已声明服务器：\n{}",
                self.mcp.servers().await?.join("\n")
            )),
            ["/mcp", "open", server] => self.mcp.open((*server).into()).await?.map(tools),
            ["/mcp", "approve", server] => self.mcp.approve((*server).into()).await?.map(tools),
            ["/mcp", "refresh", server] => self.mcp.refresh((*server).into()).await?.map(tools),
            ["/mcp", "close", server] => self
                .mcp
                .close((*server).into())
                .await?
                .map(|()| "服务器已撤回并关闭".into()),
            ["/mcp", "resources", server] => self
                .mcp
                .resources((*server).into(), None)
                .await?
                .map(entries),
            ["/mcp", "prompts", server] => {
                self.mcp.prompts((*server).into(), None).await?.map(entries)
            }
            ["/mcp", "resources", server, cursor] => self
                .mcp
                .resources((*server).into(), Some((*cursor).into()))
                .await?
                .map(entries),
            ["/mcp", "prompts", server, cursor] => self
                .mcp
                .prompts((*server).into(), Some((*cursor).into()))
                .await?
                .map(entries),
            ["/mcp", "read", server, uri] => {
                return Ok(self
                    .mcp
                    .resource((*server).into(), (*uri).into())
                    .await?
                    .map(|contents| {
                        registry::Execution::UserText(
                            contents
                                .into_iter()
                                .map(|content| {
                                    format!("MCP资源 [{}]\n{}", content.uri, content.text)
                                })
                                .collect::<Vec<_>>()
                                .join("\n"),
                        )
                    }));
            }
            ["/mcp", "prompt", server, name, arguments @ ..] => {
                let arguments = match prompt_arguments(arguments) {
                    Ok(arguments) => arguments,
                    Err(error) => return Ok(Err(error)),
                };
                return Ok(self
                    .mcp
                    .prompt((*server).into(), (*name).into(), arguments)
                    .await?
                    .map(|messages| {
                        registry::Execution::UserText(
                            messages
                                .into_iter()
                                .map(|message| {
                                    format!("MCP预设 [{}]\n{}", message.role, message.text)
                                })
                                .collect::<Vec<_>>()
                                .join("\n"),
                        )
                    }));
            }
            _ => Err(invalid()),
        };
        Ok(output.map(registry::Execution::Notice))
    }
}
struct Completer {
    mcp: McpServiceClient,
}
#[component_interface(
    namespace = "ui",
    name = "argument_completer",
    version = 1
)]
impl Completer {
    /// 仅查询本地声明名称，不启动进程、不发网络请求。
    pub async fn complete(
        &self,
        input: registry::CompleteInput,
    ) -> composition_compat::Result<
        magumu_run_controller::Result<Vec<registry::CompleteValue>>,
    > {
        Ok(Ok(self
            .mcp
            .servers()
            .await?
            .into_iter()
            .filter(|name| name.starts_with(&input.prefix))
            .take(100)
            .map(|name| registry::CompleteValue {
                revision: 0,
                value: name.clone(),
                label: name,
                description: "已声明MCP服务器".into(),
            })
            .collect()))
    }
}
fn tools(specs: Vec<magumu_run_controller::ToolSpec>) -> String {
    specs
        .into_iter()
        .map(|spec| {
            format!(
                "{} generation={}\n{}",
                spec.name, spec.generation, spec.description
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
fn entries(page: magumu_mcp_protocol::material::Page) -> String {
    let mut lines: Vec<_> = page
        .entries
        .into_iter()
        .map(|entry| {
            format!(
                "{} | {}",
                entry.name,
                entry.description.unwrap_or_default()
            )
        })
        .collect();
    if let Some(cursor) = page.next {
        lines.push(format!("下一页：{cursor}"));
    }
    lines.join("\n")
}
fn prompt_arguments(
    arguments: &[&str],
) -> magumu_run_controller::Result<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();
    for argument in arguments {
        let Some((key, value)) = argument.split_once('=') else {
            return Err(magumu_run_controller::Error::InvalidArguments(
                "提示词参数须为NAME=VALUE".into(),
            ));
        };
        if key.is_empty() || values.insert(key.into(), value.into()).is_some() {
            return Err(magumu_run_controller::Error::InvalidArguments(
                "提示词参数名称为空或重复".into(),
            ));
        }
    }
    Ok(values)
}
fn syntax() -> CommandSyntax {
    let literal = |name: &str| {
        ArgumentSpec::required(name, ArgumentKind::Literal(name.into()))
    };
    let server = || {
        ArgumentSpec::required(
            "服务器",
            ArgumentKind::Entity(Entity::Custom("mcp.servers".into())),
        )
    };
    let mut routes = vec![Route {
        arguments: vec![literal("list")],
        ..Default::default()
    }];
    for action in [
        "open",
        "approve",
        "refresh",
        "close",
        "login",
        "authorize",
        "logout",
        "group",
        "group-revoke",
    ] {
        routes.push(Route {
            arguments: vec![literal(action), server()],
            ..Default::default()
        });
    }
    for action in ["resources", "prompts"] {
        routes.push(Route {
            arguments: vec![
                literal(action),
                server(),
                ArgumentSpec::required("游标", ArgumentKind::Text).optional(),
            ],
            ..Default::default()
        });
    }
    for action in ["load", "save"] {
        routes.push(Route {
            arguments: vec![
                literal(action),
                server(),
                ArgumentSpec::required("声明文件", ArgumentKind::Text),
            ],
            ..Default::default()
        });
    }
    routes.push(Route {
        arguments: vec![
            literal("group-approve"),
            server(),
            ArgumentSpec::required(
                "修订",
                ArgumentKind::Integer {
                    min: 1,
                    max: u64::MAX,
                },
            ),
        ],
        ..Default::default()
    });
    for action in ["read", "prompt"] {
        routes.push(Route {
            arguments: vec![
                literal(action),
                server(),
                ArgumentSpec::required(
                    "资源或预设",
                    ArgumentKind::RawTail { attachments: false },
                ),
            ],
            ..Default::default()
        });
    }
    CommandSyntax { routes }
}
async fn activate(
    instance: Commands,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Commands> {
    let callback = Rc::new(Handler {
        client: instance.client.clone(),
        mcp: instance.mcp.clone(),
    })
    .export(&executor, owner.clone())?;
    let completer = Rc::new(Completer {
        mcp: instance.mcp.clone(),
    })
    .export(&executor, owner)?;
    let syntax = syntax();
    instance
        .registry
        .register_completed(
            SlashCommand {
                name: "/mcp".into(),
                usage: syntax.usage(),
                syntax,
                description: "管理MCP服务器并显式选择资源与提示词".into(),
                shortcut: None,
                generation: 0,
            },
            ObjectRef::new(callback)?,
            ObjectRef::new(completer)?,
        )
        .await?;
    Ok(instance)
}
/// 命令归可信UI所有者，模型角色从未得到该管理接口。
pub async fn install(
    app: &magumu_run_controller::Application,
    owner: &GuestContext,
    client: magumu_session_api::Client,
) -> magumu_run_controller::Result<()> {
    app.install_in::<Commands>(owner, CommandsInputs { client })
        .await
        .map_err(|_| {
            magumu_run_controller::Error::Protocol("MCP命令安装失败".into())
        })?;
    Ok(())
}
