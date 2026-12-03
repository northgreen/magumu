//! 源码切换进入统一命令/Action目录，不另设绕过Keymap的物理按键
use crate::{components::command_registry as registry, state::Ui};
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, ObjectRef, Result,
    component_interface,
};
use composition_host::Application;
use std::{cell::RefCell, rc::Rc};
use tokio::sync::watch;

#[derive(composition_host::Component)]
#[component(initialize=activate)]
struct DiagramCommands {
    #[inject]
    directory: registry::CommandControlClient,
    #[input]
    state: Rc<RefCell<Ui>>,
    #[input]
    changes: watch::Sender<u64>,
}
#[component_interface(namespace = "ui", name = "diagram_commands", version = 1)]
impl DiagramCommands {
    pub fn ready(&self) -> Result<()> {
        Ok(())
    }
}
struct Handler {
    state: Rc<RefCell<Ui>>,
    changes: watch::Sender<u64>,
}
#[component_interface(namespace = "ui", name = "command_handler", version = 2)]
impl Handler {
    pub fn invoke(
        &self,
        invocation: registry::Invocation,
    ) -> Result<magumu_orchestration::Result<registry::Execution>> {
        let mut words = invocation.text.split_whitespace();
        let command = words.next();
        let mode = words.next();
        if command != Some("/diagram-source")
            || words.next().is_some()
            || !matches!(mode, None | Some("on" | "off"))
        {
            return Ok(Err(magumu_orchestration::Error::InvalidArguments(
                "/diagram-source [on|off]".into(),
            )));
        }
        let mut state = self.state.borrow_mut();
        state.diagram_source_detail = match mode {
            Some("on") => true,
            Some("off") => false,
            _ => !state.diagram_source_detail,
        };
        state.content_generation = state.content_generation.wrapping_add(1);
        state.projection_cache.clear();
        state.history_lines.borrow_mut().clear();
        let message = if state.diagram_source_detail {
            "Mermaid：显示源码"
        } else {
            "Mermaid：显示图表"
        };
        self.changes
            .send_modify(|revision| *revision = revision.saturating_add(1));
        Ok(Ok(registry::Execution::Notice(message.into())))
    }
}
async fn activate(
    instance: DiagramCommands,
    owner: GuestContext,
    executor: LocalExecutor,
) -> Result<DiagramCommands> {
    let handler = Rc::new(Handler {
        state: instance.state.clone(),
        changes: instance.changes.clone(),
    })
    .export(&executor, owner)?;
    instance
        .directory
        .register(
            crate::SlashCommand {
                name: "/diagram-source".into(),
                usage: "[on|off]".into(),
                syntax: crate::command_syntax::CommandSyntax::sequence(vec![
                    crate::command_syntax::ArgumentSpec::required(
                        "状态",
                        crate::command_syntax::ArgumentKind::Enum(vec![
                            "on".into(),
                            "off".into(),
                        ]),
                    )
                    .optional(),
                ]),
                description: "切换Mermaid图表与完整源码".into(),
                shortcut: None,
                generation: 0,
            },
            ObjectRef::new(handler)?,
        )
        .await?;
    Ok(instance)
}
pub(crate) async fn install_commands(
    application: &Application,
    owner: &GuestContext,
    state: Rc<RefCell<Ui>>,
    changes: watch::Sender<u64>,
) -> Result<()> {
    application
        .install_in::<DiagramCommands>(
            owner,
            DiagramCommandsInputs { state, changes },
        )
        .await?;
    Ok(())
}
