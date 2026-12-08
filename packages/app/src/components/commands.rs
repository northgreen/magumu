//! 宿主组件管理命令的装配、注册与调用。公开目录可列举命令，不授予管理能力
//!
//! 依赖管理服务、命令目录与 Desktop；模块/信任状态仍由 Manager 管理
//! 清单 Buffer 归命令组件，跨服务调用保留实际 caller 的资源身份
use super::*;
use composition_compat::{
    ExportObject, LocalExecutor, ObjectRef, component_interface,
};
use magumu_tui::components::command_registry;

struct CommandDefinition {
    name: &'static str,
    method: &'static str,
    usage: &'static str,
    description: &'static str,
}

// 注册与解析共用同一份定义，避免新增命令时遗漏其管理器方法映射
const COMMANDS: &[CommandDefinition] = &[
    CommandDefinition {
        name: "/component",
        method: "trust",
        usage: "清单.json",
        description: "明确批准清单主体的full_product全产品权限（持久）",
    },
    CommandDefinition {
        name: "/component",
        method: "revoke",
        usage: "名称",
        description: "实时撤销主体及再委托的全产品能力，保留状态",
    },
    CommandDefinition {
        name: "/component",
        method: "load",
        usage: "清单.json",
        description: "加载或替换可信组件",
    },
    CommandDefinition {
        name: "/component",
        method: "reload",
        usage: "名称",
        description: "重新加载组件实现",
    },
    CommandDefinition {
        name: "/component",
        method: "unload",
        usage: "名称",
        description: "退役组件并保留用户数据",
    },
    CommandDefinition {
        name: "/component",
        method: "list",
        usage: "",
        description: "查看组件及原生代码租约",
    },
    CommandDefinition {
        name: "/provider",
        method: "provider-load",
        usage: "Provider.json",
        description: "加载Provider及其模型",
    },
    CommandDefinition {
        name: "/provider",
        method: "provider-reload",
        usage: "Provider名",
        description: "重新检查当前进程凭据并恢复停用Provider",
    },
    CommandDefinition {
        name: "/provider",
        method: "list",
        usage: "",
        description: "查看Provider配置、停用原因和组件",
    },
];

#[derive(composition_host::Component)]
#[component(initialize=activate)]
struct ComponentCommands {
    #[inject]
    manager: super::service::ManagerServiceClient,
    #[inject]
    registry: command_registry::CommandControlClient,
    #[inject]
    desktop: magumu_tui::components::DesktopClient,
}
#[component_interface(
    namespace = "app",
    name = "component_commands",
    version = 1
)]
impl ComponentCommands {
    /// 注册完成后的就绪标记；不读取或修改模块清单
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}
struct ManagementCommand {
    manager: super::service::ManagerServiceClient,
    inventory: magumu_tui::components::BufferClient,
}
struct ManagementCompleter {
    manager: super::service::ManagerServiceClient,
}
#[component_interface(
    namespace = "ui",
    name = "argument_completer",
    version = 1
)]
impl ManagementCompleter {
    pub async fn complete(
        &self,
        request: command_registry::CompleteInput,
    ) -> composition_compat::Result<Result<Vec<command_registry::CompleteValue>>>
    {
        Ok(self.manager.list().await?.map(|inventory| {
            if request.parameter == "Provider名" {
                return inventory
                    .providers
                    .into_iter()
                    .filter(|provider| {
                        provider.name.starts_with(&request.prefix)
                    })
                    .take(100)
                    .map(|provider| command_registry::CompleteValue {
                        revision: match provider.state {
                            inventory::ProviderState::Available => 1,
                            inventory::ProviderState::MissingCredential(_) => 2,
                            inventory::ProviderState::ActivationFailed(_) => 3,
                        },
                        value: provider.name.clone(),
                        label: provider.name,
                        description: format!("Provider · {:?}", provider.state),
                    })
                    .collect();
            }
            inventory
                .modules
                .into_iter()
                .filter(|module| module.name.starts_with(&request.prefix))
                .take(100)
                .map(|module| command_registry::CompleteValue {
                    revision: module.epoch.unwrap_or(0),
                    value: module.name.clone(),
                    label: module.name,
                    description: format!(
                        "组件 · {:?} · {}",
                        module.state, module.id
                    ),
                })
                .collect()
        }))
    }
}
#[component_interface(namespace = "ui", name = "command_handler", version = 2)]
impl ManagementCommand {
    /// 解析完整参数尾部并以实际 caller 调用管理器；业务错误留在内层 Result
    pub async fn invoke(
        &self,
        context: GuestContext,
        request: command_registry::Invocation,
    ) -> composition_compat::Result<Result<command_registry::Execution>> {
        let command = match ParsedCommand::parse(&request.text) {
            Ok(command) => command,
            Err(error) => return Ok(Err(error)),
        };
        let manager = self.manager.in_context(context);
        let argument = command.argument.to_owned();
        let output = match command.method {
            "trust" => manager.trust(argument).await?,
            "revoke" => manager.revoke(argument).await?,
            "load" => manager.load(argument).await?,
            "provider-load" => manager.provider_load(argument).await?,
            "provider-reload" => manager.provider_reload(argument).await?,
            "reload" => manager.reload(argument).await?,
            "unload" => manager.unload(argument).await?,
            "list" => match manager.list().await? {
                Ok(inventory) => {
                    let text = format_inventory(inventory);
                    let revision = self.inventory.revision().await?;
                    self.inventory.update(revision, text).await?;
                    self.inventory.open(true).await?;
                    Ok("受管组件清单已更新".into())
                }
                Err(error) => Err(error),
            },
            _ => unreachable!("命令定义只映射已知管理方法"),
        };
        Ok(output.map(command_registry::Execution::Notice))
    }
}

/// 仅终端展示层将管理 DTO 投影成人类可读文本
fn format_inventory(inventory: inventory::Inventory) -> String {
    let mut lines = vec!["受管组件".to_owned()];
    for provider in inventory.providers {
        lines.push(format!(
            "Provider {} | {:?} | 来源={} | 模型={}",
            provider.name,
            provider.state,
            provider.source,
            provider.models.join(", "),
        ));
    }
    for module in inventory.modules {
        let epoch = module
            .epoch
            .map_or_else(|| "无".into(), |value| value.to_string());
        lines.push(format!(
            "{} | {} | {} | {:?} | 批次 {} · 活跃实例 {}",
            module.name,
            module.interface,
            module.id,
            module.state,
            epoch,
            module.native_instances,
        ));
    }
    lines.push("保留旧版本实例".into());
    for retained in inventory.retained_code {
        lines.push(format!(
            "{} | 活跃实例 {}",
            retained.name, retained.native_instances,
        ));
    }
    lines.push("组件操作".into());
    for command in COMMANDS {
        lines.push(format!(
            "{} {} {} · {}",
            command.name,
            subcommand(command),
            command.usage,
            command.description,
        ));
    }
    lines.join("\n")
}
#[cfg(test)]
pub(super) fn contract() -> Contract {
    ComponentCommands::contract()
}

impl Manager {
    /// 在 UI parent 下注册管理命令与只读清单 Buffer，退役时回收注册
    /// 装配错误返回 Protocol；不把公开命令目录当作执行管理命令的授权
    pub async fn install_commands(&self, parent: &GuestContext) -> Result<()> {
        self.application
            .install_in::<ComponentCommands>(parent, ComponentCommandsInputs {})
            .await
            .map_err(bridge)?;
        Ok(())
    }
}

async fn activate(
    instance: ComponentCommands,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<ComponentCommands> {
    // Buffer归命令组件所有，不随每次命令的短Scope结束而离线。
    let buffer = instance
        .desktop
        .attach(
            "app.component_inventory".into(),
            "受管组件与代码租约".into(),
        )
        .await?;
    let inventory = magumu_tui::components::BufferClient::new(
        buffer.object,
        owner.clone(),
    )?;
    let handler =
        export_handler(&executor, &owner, instance.manager.clone(), inventory)?;
    let completer = Rc::new(ManagementCompleter {
        manager: instance.manager.clone(),
    })
    .export(&executor, owner)?;
    register_commands(&instance.registry, &handler, &completer).await?;
    Ok(instance)
}

fn export_handler(
    executor: &LocalExecutor,
    owner: &GuestContext,
    manager: super::service::ManagerServiceClient,
    inventory: magumu_tui::components::BufferClient,
) -> composition_compat::Result<Object> {
    Rc::new(ManagementCommand { manager, inventory })
        .export(executor, owner.clone())
}

async fn register_commands(
    registry: &command_registry::CommandControlClient,
    handler: &Object,
    completer: &Object,
) -> composition_compat::Result<()> {
    for name in ["/component", "/provider"] {
        let spec = magumu_tui::SlashCommand {
            syntax: command_syntax(name),
            name: name.into(),
            usage: command_syntax(name).usage(),
            description: if name == "/component" {
                "组件列表、加载、重载、卸载与信任授权"
            } else {
                "加载Provider及其模型"
            }
            .into(),
            shortcut: None,
            generation: 0,
        };
        // 注册效果归本次激活所有，退役时由命令目录撤销原代次注册
        registry
            .register_completed(
                spec,
                ObjectRef::new(handler.clone())?,
                ObjectRef::new(completer.clone())?,
            )
            .await?;
    }
    Ok(())
}

struct ParsedCommand {
    method: &'static str,
    argument: String,
}

fn command_syntax(name: &str) -> magumu_tui::command_syntax::CommandSyntax {
    use magumu_tui::command_syntax::{
        ArgumentKind as K, ArgumentSpec as A, CommandSyntax, Entity, PathBase,
        Route,
    };
    let routes = COMMANDS
        .iter()
        .filter(|command| command.name == name)
        .map(|command| {
            let sub = subcommand(command);
            let mut arguments = vec![A::required(sub, K::Literal(sub.into()))];
            if !command.usage.is_empty() {
                let kind = if matches!(
                    command.method,
                    "load" | "trust" | "provider-load"
                ) {
                    K::Path {
                        base: PathBase::Cwd,
                        directories: false,
                        extensions: vec!["json".into()],
                    }
                } else {
                    K::Entity(Entity::Component)
                };
                arguments.push(A::required(command.usage, kind));
            }
            Route {
                arguments,
                ..Default::default()
            }
        })
        .collect();
    CommandSyntax { routes }
}
fn subcommand(command: &CommandDefinition) -> &'static str {
    match command.method {
        "provider-load" => "load",
        "provider-reload" => "reload",
        method => method,
    }
}

impl ParsedCommand {
    fn parse(text: &str) -> Result<Self> {
        let tokens = magumu_tui::command_syntax::tokenize(text);
        let name = tokens
            .first()
            .map(|token| token.value.as_str())
            .unwrap_or("");
        let sub = tokens
            .get(1)
            .map(|token| token.value.as_str())
            .unwrap_or("");
        let command = COMMANDS
            .iter()
            .find(|command| command.name == name && subcommand(command) == sub)
            .ok_or_else(|| {
                Error::InvalidArguments(
                    "未知组件管理命令，请使用 /component list 或 /help 查看"
                        .into(),
                )
            })?;
        let parsed = command_syntax(name)
            .parse(text)
            .map_err(Error::InvalidArguments)?;
        let argument = parsed
            .arguments
            .get(1)
            .map(|argument| argument.value.clone())
            .unwrap_or_default();
        if !command.usage.is_empty() && argument.is_empty() {
            return Err(Error::InvalidArguments(
                "组件管理命令缺少参数，请使用 /component list 或 /help 查看"
                    .into(),
            ));
        }
        Ok(Self {
            method: command.method,
            argument,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    #[test]
    fn inventory_text_keeps_state_epoch_and_retained_instances() {
        let inventory = inventory::Inventory {
            providers: vec![],
            modules: vec![inventory::Module {
                name: "module".into(),
                interface: "test.module/v1".into(),
                id: "opaque-id".into(),
                state: inventory::ModuleState::Faulted,
                epoch: Some(u64::MAX),
                native_instances: 2,
            }],
            retained_code: vec![inventory::RetainedCode {
                name: "old-module".into(),
                native_instances: 3,
            }],
        };
        let text = format_inventory(inventory);
        assert!(text.contains("module | test.module/v1 | opaque-id | Faulted"));
        assert!(text.contains(&format!("批次 {} · 活跃实例 2", u64::MAX)));
        assert!(text.contains("保留旧版本实例\nold-module | 活跃实例 3"));
        assert!(!text.contains("{\""));
    }
    #[test]
    fn generated_command_interfaces_preserve_existing_wire_contracts() {
        let previous = Contract {
            interface: InterfaceId {
                namespace: "app".into(),
                name: "component_commands".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "ready".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            )]),
        };
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
        assert_eq!(
            ManagementCommand::contract().fingerprint().unwrap(),
            command_registry::handler_contract().fingerprint().unwrap()
        );
    }

    #[test]
    fn registered_commands_parse_to_their_methods_without_splitting_the_argument()
     {
        for command in COMMANDS {
            if command.method == "list" {
                assert!(ParsedCommand::parse("/component list extra").is_err());
                continue;
            }
            let input = format!(
                "{} {}  \"路径 with spaces/配置.json\"  ",
                command.name,
                subcommand(command)
            );
            let parsed = ParsedCommand::parse(&input).unwrap();
            assert_eq!(parsed.method, command.method);
            assert_eq!(parsed.argument, "路径 with spaces/配置.json");
        }
        let parsed =
            ParsedCommand::parse("/component load\t清单.json").unwrap();
        assert_eq!(parsed.argument, "清单.json");
        assert_eq!(
            ParsedCommand::parse("/component list").unwrap().argument,
            ""
        );
    }

    #[test]
    fn unknown_commands_and_missing_required_arguments_are_rejected() {
        for name in [
            "",
            "/unknown",
            "/component-load-extra",
            "/component mystery",
            "/provider mystery file.json",
            "/component list extra",
        ] {
            assert!(ParsedCommand::parse(name).is_err());
        }
        for command in
            COMMANDS.iter().filter(|command| !command.usage.is_empty())
        {
            assert!(ParsedCommand::parse(command.name).is_err());
            assert!(
                ParsedCommand::parse(&format!("{} \t ", command.name)).is_err()
            );
        }
    }
}
