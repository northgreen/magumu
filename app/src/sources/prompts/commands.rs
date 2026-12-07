//! 受管预设命令与绑定目录代次的参数补全。
use super::messages;
use super::{Metadata, Snapshot, service::PromptServiceClient};
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, ObjectRef, component_interface,
};
use magumu_tui::{
    SlashCommand,
    command_syntax::{
        ArgumentKind as K, ArgumentSpec as A, CommandSyntax, Entity, Route,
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
    prompts: PromptServiceClient,
    #[inject]
    registry: registry::CommandControlClient,
    #[inject]
    desktop: DesktopClient,
    #[inject]
    locale: magumu_tui::localization::LocaleServiceClient,
}
#[component_interface(namespace = "app", name = "prompt_commands", version = 1)]
impl Commands {
    pub fn ready(&self) -> composition_compat::Result<()> {
        Ok(())
    }
}
struct Handler {
    locale: magumu_tui::localization::LocaleServiceClient,
    desktop: DesktopClient,
    presentation_title: RefCell<String>,
    client: magumu_session_api::Client,
    prompts: PromptServiceClient,
    registry: registry::CommandControlClient,
    buffer: BufferClient,
    owner: GuestContext,
    executor: LocalExecutor,
    aliases: RefCell<Vec<String>>,
    weak: std::rc::Weak<Handler>,
}
struct Invocation {
    handler: Rc<Handler>,
    generation: Option<u64>,
}
#[component_interface(namespace = "ui", name = "command_handler", version = 2)]
impl Invocation {
    pub async fn invoke(
        &self,
        request: registry::Invocation,
    ) -> composition_compat::Result<
        magumu_run_controller::Result<registry::Execution>,
    > {
        self.handler.invoke(request, self.generation).await
    }
}
struct Completer {
    prompts: PromptServiceClient,
    name: Option<String>,
    generation: Option<u64>,
}
#[component_interface(
    namespace = "ui",
    name = "argument_completer",
    version = 1
)]
impl Completer {
    pub async fn complete(
        &self,
        input: registry::CompleteInput,
    ) -> composition_compat::Result<
        magumu_run_controller::Result<Vec<registry::CompleteValue>>,
    > {
        let snapshot = self.prompts.snapshot().await?;
        if self.generation.is_some_and(|g| g != snapshot.generation) {
            return Ok(Ok(vec![]));
        }
        let rows = if let Some(name) = &self.name {
            snapshot
                .prompts
                .iter()
                .find(|p| &p.name == name)
                .into_iter()
                .flat_map(|p| &p.parameters)
                .filter(|p| p.name == input.parameter)
                .filter_map(|p| {
                    p.default
                        .as_ref()
                        .filter(|v| v.starts_with(&input.prefix))
                        .map(|v| registry::CompleteValue {
                            revision: snapshot.generation,
                            value: v.clone(),
                            label: p.name.clone(),
                            description: p.description.clone(),
                        })
                })
                .collect()
        } else {
            snapshot
                .prompts
                .iter()
                .filter(|p| p.name.starts_with(&input.prefix))
                .take(100)
                .map(|p| registry::CompleteValue {
                    revision: snapshot.generation,
                    value: p.name.clone(),
                    label: p.name.clone(),
                    description: format!("{} · {}", p.description, p.location)
                        .chars()
                        .take(128)
                        .collect(),
                })
                .collect()
        };
        Ok(Ok(rows))
    }
}
impl Handler {
    async fn invoke(
        &self,
        request: registry::Invocation,
        generation: Option<u64>,
    ) -> composition_compat::Result<
        magumu_run_controller::Result<registry::Execution>,
    > {
        let snapshot = self.prompts.snapshot().await?;
        if generation.is_some_and(|g| g != snapshot.generation) {
            return Ok(Err(magumu_run_controller::Error::InvalidTransition(
                messages::label(&self.locale, messages::DIRECTORY_CHANGED)
                    .await?,
            )));
        }
        let tokens = magumu_tui::command_syntax::tokenize(&request.text);
        let values =
            tokens.iter().map(|t| t.value.as_str()).collect::<Vec<_>>();
        match values.as_slice() {
            ["/prompt", "list"] | ["/prompt"] => {
                self.show(snapshot, None).await
            }
            ["/prompt", "show", name] => self.show(snapshot, Some(name)).await,
            ["/prompt", "reload"] => {
                let snapshot = match self.prompts.reload().await? {
                    Ok(snapshot) => snapshot,
                    Err(error) => return Ok(Err(error)),
                };
                if let Some(handler) = self.weak.upgrade() {
                    handler.aliases(&snapshot).await?;
                }
                Ok(Ok(registry::Execution::Notice(
                    messages::generation(
                        &self.locale,
                        "prompt-reloaded",
                        snapshot.generation,
                    )
                    .await?,
                )))
            }
            ["/prompt", "use", name, ..] => {
                let offset = if tokens.get(3).is_some_and(|t| t.value == "--") {
                    tokens[3].range.end
                } else {
                    tokens[2].range.end
                };
                self.expand(
                    request.agent,
                    name,
                    snapshot.generation,
                    tail(&request.text, offset),
                )
                .await
            }
            [first, ..] if first.starts_with("/prompt:") => {
                self.expand(
                    request.agent,
                    &first[8..],
                    snapshot.generation,
                    tail(&request.text, tokens[0].range.end),
                )
                .await
            }
            _ => Ok(Err(magumu_run_controller::Error::InvalidArguments(
                "/prompt list|show NAME|reload|use NAME -- 参数".into(),
            ))),
        }
    }
    async fn expand(
        &self,
        agent: Option<magumu_run_controller::Id>,
        name: &str,
        generation: u64,
        args: String,
    ) -> composition_compat::Result<
        magumu_run_controller::Result<registry::Execution>,
    > {
        let state = match self.client.snapshot().await {
            Ok(s) => s,
            Err(e) => return Ok(Err(e)),
        };
        let Some(agent) = agent.and_then(|id| state.agents.get(&id)) else {
            return Ok(Err(magumu_run_controller::Error::Unknown(
                "agent".into(),
            )));
        };
        Ok(self
            .prompts
            .expand_for(
                agent.workspace.clone().into(),
                name.into(),
                generation,
                args,
            )
            .await?
            .map(registry::Execution::UserText))
    }
    async fn show(
        &self,
        snapshot: Snapshot,
        name: Option<&str>,
    ) -> composition_compat::Result<
        magumu_run_controller::Result<registry::Execution>,
    > {
        let title =
            messages::label(&self.locale, messages::DIRECTORY_TITLE).await?;
        let changed = *self.presentation_title.borrow() != title;
        if changed {
            // 同owner的attach复用原Buffer，只更新目录标题与已有归属。
            self.desktop
                .attach("app.prompts".into(), title.clone())
                .await?;
            *self.presentation_title.borrow_mut() = title;
        }
        let mut lines = vec![
            messages::generation(
                &self.locale,
                "prompt-heading",
                snapshot.generation,
            )
            .await?,
        ];
        for prompt in snapshot
            .prompts
            .iter()
            .filter(|p| name.is_none_or(|n| n == p.name))
        {
            lines.push(format!(
                "{} | {} | {}",
                prompt.name, prompt.description, prompt.location
            ));
            for parameter in &prompt.parameters {
                lines.push(format!(
                    "  {}: {} · default={:?}",
                    parameter.name, parameter.description, parameter.default
                ));
            }
        }
        if name.is_some() && lines.len() == 1 {
            return Ok(Err(magumu_run_controller::Error::Unknown(
                "prompt".into(),
            )));
        }
        lines.extend(snapshot.conflicts);
        let revision = self.buffer.revision().await?;
        self.buffer.update(revision, lines.join("\n")).await?;
        self.buffer.open(true).await?;
        Ok(Ok(registry::Execution::Notice(
            messages::label(&self.locale, messages::METADATA_SHOWN).await?,
        )))
    }
    async fn aliases(
        self: &Rc<Self>,
        snapshot: &Snapshot,
    ) -> composition_compat::Result<()> {
        for name in self.aliases.take() {
            self.registry.unregister(name).await?;
        }
        for prompt in &snapshot.prompts {
            self.register(
                format!("/prompt:{}", prompt.name),
                alias_syntax(prompt),
                format!("{} · {}", prompt.description, prompt.location),
                Some(snapshot.generation),
                Some(prompt.name.clone()),
            )
            .await?;
        }
        Ok(())
    }
    async fn register(
        self: &Rc<Self>,
        name: String,
        syntax: CommandSyntax,
        description: String,
        generation: Option<u64>,
        preset: Option<String>,
    ) -> composition_compat::Result<()> {
        let invocation = Rc::new(Invocation {
            handler: self.clone(),
            generation,
        })
        .export(&self.executor, self.owner.clone())?;
        let completer = Rc::new(Completer {
            prompts: self.prompts.clone(),
            generation,
            name: preset,
        })
        .export(&self.executor, self.owner.clone())?;
        self.registry
            .register_completed(
                SlashCommand {
                    name: name.clone(),
                    usage: syntax.usage(),
                    syntax,
                    description: description.chars().take(64).collect(),
                    shortcut: None,
                    generation: 0,
                },
                ObjectRef::new(invocation)?,
                ObjectRef::new(completer)?,
            )
            .await?;
        if generation.is_some() {
            self.aliases.borrow_mut().push(name);
        }
        Ok(())
    }
}
fn alias_syntax(prompt: &Metadata) -> CommandSyntax {
    CommandSyntax::sequence(
        prompt
            .parameters
            .iter()
            .map(|p| {
                let arg = A::required(
                    &p.name,
                    K::Entity(Entity::Custom(format!("prompt:{}", p.name))),
                );
                if p.default.is_some() {
                    arg.optional()
                } else {
                    arg
                }
            })
            .collect(),
    )
}
fn primary_syntax() -> CommandSyntax {
    let literal = |s: &str| A::required(s, K::Literal(s.into()));
    let name =
        || A::required("预设", K::Entity(Entity::Custom("prompts".into())));
    CommandSyntax {
        routes: vec![
            Route::default(),
            Route {
                arguments: vec![A::required(
                    "操作",
                    K::Enum(vec!["list".into(), "reload".into()]),
                )],
                ..Default::default()
            },
            Route {
                arguments: vec![literal("show"), name()],
                ..Default::default()
            },
            Route {
                arguments: vec![literal("use"), name()],
                ..Default::default()
            },
            Route {
                arguments: vec![
                    literal("use"),
                    name(),
                    literal("--"),
                    A::required("参数", K::RawTail { attachments: false })
                        .optional(),
                ],
                ..Default::default()
            },
        ],
    }
}
fn tail(text: &str, offset: usize) -> String {
    text[offset..]
        .strip_prefix(char::is_whitespace)
        .unwrap_or(&text[offset..])
        .into()
}
async fn activate(
    instance: Commands,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Commands> {
    let title =
        messages::label(&instance.locale, messages::DIRECTORY_TITLE).await?;
    let attached = instance
        .desktop
        .attach("app.prompts".into(), title.clone())
        .await?;
    let buffer = BufferClient::new(attached.object, owner.clone())?;
    let handler = Rc::new_cyclic(|weak| Handler {
        locale: instance.locale.clone(),
        desktop: instance.desktop.clone(),
        presentation_title: RefCell::new(title.clone()),
        client: instance.client.clone(),
        prompts: instance.prompts.clone(),
        registry: instance.registry.clone(),
        buffer,
        owner: owner.clone(),
        executor: executor.clone(),
        aliases: RefCell::new(vec![]),
        weak: weak.clone(),
    });
    handler
        .register(
            "/prompt".into(),
            primary_syntax(),
            messages::label(&instance.locale, messages::COMMAND_DESCRIPTION)
                .await?,
            None,
            None,
        )
        .await?;
    let snapshot = handler.prompts.snapshot().await?;
    handler.aliases(&snapshot).await?;
    Ok(instance)
}
/// 注册预设目录及展开命令；只接入当前应用，不发送模型请求。
pub async fn install(
    app: &magumu_run_controller::Application,
    owner: &GuestContext,
    client: magumu_session_api::Client,
) -> magumu_run_controller::Result<()> {
    app.install_in::<Commands>(owner, CommandsInputs { client })
        .await
        .map_err(|e| magumu_run_controller::Error::Protocol(e.to_string()))?;
    Ok(())
}
