//! 两种 slash 入口共用展开；候选只查询冻结元数据。
use super::{Snapshot, service::SkillServiceClient};
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, ObjectRef, component_interface,
};
use magumu_tui::{
    SlashCommand,
    command_syntax::{
        ArgumentKind, ArgumentSpec, CommandSyntax, Entity, Route,
    },
    components::{BufferClient, DesktopClient, command_registry as registry},
};
use std::{cell::RefCell, rc::Rc};

#[derive(composition_host::Component)]
#[component(initialize = activate)]
struct Commands {
    #[input]
    client: magumu_session_api::Client,
    #[inject]
    skills: SkillServiceClient,
    #[inject]
    registry: registry::CommandControlClient,
    #[inject]
    desktop: DesktopClient,
}
#[component_interface(namespace = "app", name = "skill_commands", version = 1)]
impl Commands {
    /// 命令就绪检查，没有模型调用。
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}
struct Handler {
    client: magumu_session_api::Client,
    skills: SkillServiceClient,
    registry: registry::CommandControlClient,
    buffer: BufferClient,
    owner: GuestContext,
    executor: LocalExecutor,
    aliases: RefCell<Vec<String>>,
    weak: std::rc::Weak<Handler>,
}
struct Alias {
    handler: Rc<Handler>,
    generation: u64,
}
#[component_interface(namespace = "ui", name = "command_handler", version = 2)]
impl Alias {
    /// 旧代次直接拒绝，正文始终走共享展开实现。
    pub async fn invoke(
        &self,
        request: registry::Invocation,
    ) -> composition_compat::Result<
        magumu_run_controller::Result<registry::Execution>,
    > {
        self.handler.execute(request, Some(self.generation)).await
    }
}
#[component_interface(namespace = "ui", name = "command_handler", version = 2)]
impl Handler {
    /// 显式 list/show/reload/use；show 只展示元数据。
    pub async fn invoke(
        &self,
        request: registry::Invocation,
    ) -> composition_compat::Result<
        magumu_run_controller::Result<registry::Execution>,
    > {
        self.execute(request, None).await
    }
}
struct Completer {
    skills: SkillServiceClient,
}
#[component_interface(
    namespace = "ui",
    name = "argument_completer",
    version = 1
)]
impl Completer {
    /// 补全只克隆元数据，绝无正文读取或生成调用。
    pub async fn complete(
        &self,
        input: registry::CompleteInput,
    ) -> composition_compat::Result<
        magumu_run_controller::Result<Vec<registry::CompleteValue>>,
    > {
        let snapshot = self.skills.snapshot().await?;
        Ok(Ok(snapshot
            .skills
            .iter()
            .filter(|skill| skill.name.starts_with(&input.prefix))
            .take(100)
            .map(|skill| registry::CompleteValue {
                revision: snapshot.generation,
                value: skill.name.clone(),
                label: skill.name.clone(),
                description: skill.description.clone(),
            })
            .collect()))
    }
}
impl Handler {
    async fn execute(
        &self,
        request: registry::Invocation,
        generation: Option<u64>,
    ) -> composition_compat::Result<
        magumu_run_controller::Result<registry::Execution>,
    > {
        let snapshot = self.skills.snapshot().await?;
        if generation.is_some_and(|value| value != snapshot.generation) {
            return Ok(Err(magumu_run_controller::Error::InvalidTransition(
                "技能目录已重载".into(),
            )));
        }
        let action = match parse(&request.text) {
            Ok(action) => action,
            Err(error) => return Ok(Err(error)),
        };
        match action {
            Action::Use(name, args) => {
                self.expand_user(request.agent, name, snapshot.generation, args)
                    .await
            }
            Action::List => self.show(snapshot, None).await,
            Action::Show(name) => self.show(snapshot, Some(name)).await,
            Action::Reload => self.reload().await,
        }
    }
    /// 目标工作区来自协调器，正文无法为自己指定读取身份。
    async fn expand_user(
        &self,
        agent: Option<magumu_run_controller::Id>,
        name: String,
        generation: u64,
        args: String,
    ) -> composition_compat::Result<
        magumu_run_controller::Result<registry::Execution>,
    > {
        let state = match self.client.snapshot().await {
            Ok(state) => state,
            Err(error) => return Ok(Err(error)),
        };
        let Some(agent) = agent.and_then(|id| state.agents.get(&id)) else {
            return Ok(Err(magumu_run_controller::Error::Unknown(
                "agent".into(),
            )));
        };
        Ok(self
            .skills
            .expand_for(agent.workspace.clone().into(), name, generation, args)
            .await?
            .map(registry::Execution::UserText)
            .map_err(|error| error.into_agent_error()))
    }
    /// 主命令身份保持不变，别名及补全代次随目录刷新。
    async fn reload(
        &self,
    ) -> composition_compat::Result<
        magumu_run_controller::Result<registry::Execution>,
    > {
        let snapshot = match self.skills.reload().await? {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok(Err(error.into_agent_error())),
        };
        if let Some(handler) = self.weak.upgrade() {
            handler.register_aliases().await?;
        }
        Ok(Ok(registry::Execution::Notice(format!(
            "技能目录已重载 generation={}",
            snapshot.generation,
        ))))
    }
    async fn show(
        &self,
        snapshot: Snapshot,
        name: Option<String>,
    ) -> composition_compat::Result<
        magumu_run_controller::Result<registry::Execution>,
    > {
        let mut lines =
            vec![format!("技能目录 generation={}", snapshot.generation)];
        for skill in snapshot
            .skills
            .iter()
            .filter(|s| name.as_ref().is_none_or(|n| n == &s.name))
        {
            lines.push(format!(
                "{} | {} | {} | disable-model-invocation={}",
                skill.name,
                skill.description,
                skill.location,
                skill.disable_model_invocation
            ));
        }
        if name.is_some() && lines.len() == 1 {
            return Ok(Err(magumu_run_controller::Error::InvalidArguments(
                "技能不存在".into(),
            )));
        }
        lines.extend(snapshot.conflicts);
        let revision = self.buffer.revision().await?;
        self.buffer.update(revision, lines.join("\n")).await?;
        self.buffer.open(true).await?;
        Ok(Ok(registry::Execution::Notice("技能目录已显示".into())))
    }
}
/// 解析后的操作，原始尾部保持原字节。
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    /// 查询全部元数据。
    List,
    /// 查询具名元数据。
    Show(String),
    /// 显式重载。
    Reload,
    /// 显式展开正文与参数。
    Use(String, String),
}
/// 两个入口共享一个解析器；仅消费分隔符及其后一个空白。
pub fn parse(text: &str) -> magumu_run_controller::Result<Action> {
    let tokens = magumu_tui::command_syntax::tokenize(text);
    let invalid = || {
        magumu_run_controller::Error::InvalidArguments(
            "/skill list|show NAME|reload|use NAME -- args；/skill:NAME args"
                .into(),
        )
    };
    let first = tokens.first().ok_or_else(invalid)?;
    if let Some(name) = first.value.strip_prefix("/skill:") {
        if name.is_empty() {
            return Err(invalid());
        }
        return Ok(Action::Use(name.into(), tail(text, first.range.end)));
    }
    match tokens
        .iter()
        .map(|t| t.value.as_str())
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["/skill", "list"] => Ok(Action::List),
        ["/skill", "reload"] => Ok(Action::Reload),
        ["/skill", "show", name] => Ok(Action::Show((*name).into())),
        ["/skill", "use", name, "--", ..] => {
            Ok(Action::Use((*name).into(), tail(text, tokens[3].range.end)))
        }
        ["/skill", "use", name] => {
            Ok(Action::Use((*name).into(), String::new()))
        }
        _ => Err(invalid()),
    }
}
fn tail(text: &str, offset: usize) -> String {
    let tail = &text[offset..];
    tail.strip_prefix(char::is_whitespace)
        .unwrap_or(tail)
        .into()
}
fn syntax() -> CommandSyntax {
    let skill = || {
        ArgumentSpec::required(
            "技能",
            ArgumentKind::Entity(Entity::Custom("skills".into())),
        )
    };
    let literal = |text: &str| {
        ArgumentSpec::required(text, ArgumentKind::Literal(text.into()))
    };
    CommandSyntax {
        routes: vec![
            Route {
                arguments: vec![ArgumentSpec::required(
                    "操作",
                    ArgumentKind::Enum(vec!["list".into(), "reload".into()]),
                )],
                ..Default::default()
            },
            Route {
                arguments: vec![literal("show"), skill()],
                ..Default::default()
            },
            Route {
                arguments: vec![literal("use"), skill()],
                ..Default::default()
            },
            Route {
                arguments: vec![
                    literal("use"),
                    skill(),
                    literal("--"),
                    ArgumentSpec::required(
                        "参数",
                        ArgumentKind::RawTail { attachments: false },
                    )
                    .optional(),
                ],
                ..Default::default()
            },
        ],
    }
}
async fn activate(
    instance: Commands,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Commands> {
    let attached = instance
        .desktop
        .attach("app.skills".into(), "技能目录".into())
        .await?;
    let buffer = BufferClient::new(attached.object, owner.clone())?;
    let handler = Rc::new_cyclic(|weak| Handler {
        client: instance.client.clone(),
        skills: instance.skills.clone(),
        registry: instance.registry.clone(),
        buffer,
        owner: owner.clone(),
        executor: executor.clone(),
        aliases: RefCell::new(vec![]),
        weak: weak.clone(),
    });
    handler.register_primary().await?;
    handler.register_aliases().await?;
    Ok(instance)
}
impl Handler {
    /// 主命令及其只读候选提供者按同一 owner 登记。
    async fn register_primary(
        self: &Rc<Self>,
    ) -> composition_compat::Result<()> {
        let callback =
            self.clone().export(&self.executor, self.owner.clone())?;
        let completer = Rc::new(Completer {
            skills: self.skills.clone(),
        })
        .export(&self.executor, self.owner.clone())?;
        let syntax = syntax();
        self.registry
            .register_completed(
                SlashCommand {
                    name: "/skill".into(),
                    usage: syntax.usage(),
                    syntax,
                    description: "列出、查看、重载及显式使用技能".into(),
                    shortcut: None,
                    generation: 0,
                },
                ObjectRef::new(callback)?,
                ObjectRef::new(completer)?,
            )
            .await?;
        Ok(())
    }
    /// 撤回旧别名后重新发布，迟到回调仍受代次校验。
    async fn register_aliases(
        self: &Rc<Self>,
    ) -> composition_compat::Result<()> {
        let previous = self.aliases.take();
        for name in previous {
            self.registry.unregister(name).await?;
        }
        let snapshot = self.skills.snapshot().await?;
        for skill in snapshot.skills {
            let name = format!("/skill:{}", skill.name);
            let syntax = CommandSyntax::sequence(vec![
                ArgumentSpec::required(
                    "参数",
                    ArgumentKind::RawTail { attachments: false },
                )
                .optional(),
            ]);
            let handler = Rc::new(Alias {
                handler: self.clone(),
                generation: snapshot.generation,
            })
            .export(&self.executor, self.owner.clone())?;
            self.registry
                .register(
                    SlashCommand {
                        name: name.clone(),
                        usage: syntax.usage(),
                        syntax,
                        description: skill
                            .description
                            .chars()
                            .take(80)
                            .collect(),
                        shortcut: None,
                        generation: 0,
                    },
                    ObjectRef::new(handler)?,
                )
                .await?;
            self.aliases.borrow_mut().push(name);
        }
        Ok(())
    }
}
/// 在可信 UI owner 下安装技能命令，权限保持在宿主控制门面。
pub async fn install(
    app: &magumu_run_controller::Application,
    owner: &GuestContext,
    client: magumu_session_api::Client,
) -> magumu_run_controller::Result<()> {
    app.install_in::<Commands>(owner, CommandsInputs { client })
        .await
        .map_err(|error| {
            magumu_run_controller::Error::Protocol(error.to_string())
        })?;
    Ok(())
}
