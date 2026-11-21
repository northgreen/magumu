//! 宿主组件管理命令的装配、注册与调用。公开目录可列举命令，不授予管理能力
use super::*;
use composition_compat::{ExportObject, LocalExecutor, ObjectRef, component_interface};
use next_tui::components::command_registry;

struct CommandDefinition {
    name: &'static str,
    method: &'static str,
    usage: &'static str,
    description: &'static str,
}

// 注册与解析共用同一份定义，避免新增命令时遗漏其管理器方法映射
const COMMANDS: &[CommandDefinition] = &[
    CommandDefinition {
        name: "/component-load",
        method: "load",
        usage: "清单.json",
        description: "加载或替换可信组件",
    },
    CommandDefinition {
        name: "/component-reload",
        method: "reload",
        usage: "名称",
        description: "重新加载组件实现",
    },
    CommandDefinition {
        name: "/component-unload",
        method: "unload",
        usage: "名称",
        description: "退役组件并保留用户数据",
    },
    CommandDefinition {
        name: "/components",
        method: "list",
        usage: "",
        description: "查看组件及原生代码租约",
    },
    CommandDefinition {
        name: "/provider-load",
        method: "provider-load",
        usage: "Provider.json",
        description: "加载Provider及其模型",
    },
];

struct ComponentCommands;
#[component_interface(namespace = "app", name = "component_commands", version = 1)]
impl ComponentCommands {
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}
struct ManagementCommand {
    manager: Object,
}
#[component_interface(namespace = "ui", name = "command_handler", version = 1)]
impl ManagementCommand {
    pub async fn invoke(
        &self,
        context: GuestContext,
        input: String,
    ) -> composition_compat::Result<String> {
        let request: command_registry::Invocation =
            serde_json::from_str(&input).map_err(foreign)?;
        let command = ParsedCommand::parse(&request.text)?;
        let manager = super::service::ManagerServiceClient::new(self.manager.clone(), context)?;
        let argument = command.argument.to_owned();
        let output = match command.method {
            "load" => manager.load(argument).await?,
            "provider-load" => manager.provider_load(argument).await?,
            "reload" => manager.reload(argument).await?,
            "unload" => manager.unload(argument).await?,
            "list" => manager.list(argument).await?,
            _ => unreachable!("命令定义只映射已知管理方法"),
        };
        command_result(Wire::String(output))
    }
}
pub(super) fn contract() -> Contract {
    ComponentCommands::contract()
}

impl Manager {
    pub async fn install_commands(&self, parent: &GuestContext) -> Result<()> {
        self.application
            .provide_in(
                parent,
                contract(),
                vec![INTERFACE.into(), command_registry::INTERFACE.into()],
                |owner, executor| Box::pin(activate(owner, executor)),
            )
            .await
            .map_err(bridge)?;
        Ok(())
    }
}

async fn activate(
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Object> {
    let manager = owner.require_object(INTERFACE).await?;
    let registry = owner.require_object(command_registry::INTERFACE).await?;
    let handler = export_handler(&executor, &owner, manager)?;
    register_commands(&owner, &registry, &handler).await?;
    export_ready(&executor, owner)
}

fn export_handler(
    executor: &LocalExecutor,
    owner: &GuestContext,
    manager: Object,
) -> composition_compat::Result<Object> {
    Rc::new(ManagementCommand { manager }).export(executor, owner.clone())
}

async fn register_commands(
    owner: &GuestContext,
    registry: &Object,
    handler: &Object,
) -> composition_compat::Result<()> {
    let registry = command_registry::CommandDirectoryClient::new(registry.clone(), owner.clone())?;
    for command in COMMANDS {
        let spec = next_tui::SlashCommand {
            name: command.name.into(),
            usage: command.usage.into(),
            description: command.description.into(),
            shortcut: None,
            generation: 0,
        };
        let input = serde_json::to_string(&spec).map_err(foreign)?;
        // 注册效果归本次激活所有，退役时由命令目录撤销原代次注册
        registry
            .register(input, ObjectRef::new(handler.clone())?)
            .await?;
    }
    Ok(())
}

fn export_ready(
    executor: &LocalExecutor,
    owner: GuestContext,
) -> composition_compat::Result<Object> {
    Rc::new(ComponentCommands).export(executor, owner)
}

struct ParsedCommand<'a> {
    method: &'static str,
    argument: &'a str,
}

impl<'a> ParsedCommand<'a> {
    fn parse(text: &'a str) -> composition_compat::Result<Self> {
        let mut words = text.splitn(2, char::is_whitespace);
        let name = words.next().unwrap_or("");
        let command = COMMANDS
            .iter()
            .find(|command| command.name == name)
            .ok_or_else(|| foreign("未知组件管理命令"))?;
        let argument = words.next().unwrap_or("").trim();
        if !command.usage.is_empty() && argument.is_empty() {
            return Err(foreign("组件管理命令缺少参数"));
        }
        Ok(Self {
            method: command.method,
            argument,
        })
    }
}

fn command_result(output: Wire) -> composition_compat::Result<String> {
    let Wire::String(output) = output else {
        return Err(foreign("组件管理器返回错误类型"));
    };
    // 管理器业务失败仍是命令提示文本；桥接/协议失败继续作为调用错误传播
    let result: Result<String> = serde_json::from_str(&output).map_err(foreign)?;
    let message = match result {
        Ok(message) => message,
        Err(error) => error.to_string(),
    };
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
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
    fn registered_commands_parse_to_their_methods_without_splitting_the_argument() {
        for command in COMMANDS {
            let input = format!("{}  路径 with spaces/配置.json  ", command.name);
            let parsed = ParsedCommand::parse(&input).unwrap();
            assert_eq!(parsed.method, command.method);
            assert_eq!(parsed.argument, "路径 with spaces/配置.json");
        }
        let parsed = ParsedCommand::parse("/component-load\t清单.json").unwrap();
        assert_eq!(parsed.argument, "清单.json");
        assert_eq!(ParsedCommand::parse("/components").unwrap().argument, "");
    }

    #[test]
    fn unknown_commands_and_missing_required_arguments_are_rejected() {
        for name in ["", "/unknown", "/component-load-extra"] {
            assert!(ParsedCommand::parse(name).is_err());
        }
        for command in COMMANDS.iter().filter(|command| !command.usage.is_empty()) {
            assert!(ParsedCommand::parse(command.name).is_err());
            assert!(ParsedCommand::parse(&format!("{} \t ", command.name)).is_err());
        }
    }

    #[test]
    fn manager_business_errors_remain_messages_but_invalid_wire_results_fail() {
        let success: Result<String> = Ok("已加载".into());
        let effect =
            command_result(Wire::String(serde_json::to_string(&success).unwrap())).unwrap();
        assert_eq!(effect, "已加载");
        let failure: Result<String> = Err(Error::Unknown("component".into()));
        let effect =
            command_result(Wire::String(serde_json::to_string(&failure).unwrap())).unwrap();
        assert_eq!(effect, Error::Unknown("component".into()).to_string());
        assert!(command_result(Wire::Null).is_err());
        assert!(command_result(Wire::String("not JSON".into())).is_err());
    }
}
