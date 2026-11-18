//! 候选策略通过core计算，Desktop保存窗口局部选择；候选始终只补全、不执行
use crate::{BufferKind, SlashCommand, Ui, commands::CandidateProjection};
use composition_compat::{
    Contract, Effect, GuestContext, InterfaceId, Method, Object, Shape, Value as Wire,
};
use next_agent::{Application, Error, Result};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    time::Duration,
};
pub const INTERFACE: &str = "ui.completion/v1";
pub fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "ui".into(),
            name: "completion".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "filter".into(),
            Method {
                arguments: vec![Shape::String],
                output: Shape::String,
            },
        )]),
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub text: String,
    pub cursor: usize,
    pub commands: Vec<SlashCommand>,
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub name: String,
    pub generation: u64,
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("候选组件：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
pub(super) async fn install(application: &Application, root: &GuestContext) -> Result<()> {
    application
        .provide_in(
            root,
            contract(),
            vec![super::control::INTERFACE.into()],
            move |owner, executor| {
                Box::pin(async move {
                    let desktop = owner.require_object(super::control::INTERFACE).await?;
                    let cleanup = executor.endpoint(move |_, _| {
                        let desktop = desktop.clone();
                        Box::pin(async move {
                            Ok(Effect::new(
                                Wire::Null,
                                Box::new(move |context| {
                                    Box::pin(async move {
                                        desktop
                                            .invoke(&context, "completion_offline", vec![])
                                            .await?;
                                        Ok(())
                                    })
                                }),
                            ))
                        })
                    })?;
                    owner.invoke(cleanup, Wire::Null).await?;
                    Object::export(&executor, owner, contract(), move |_, _, mut args| {
                        Box::pin(async move {
                            let Wire::String(input) = args.remove(0) else {
                                unreachable!()
                            };
                            let request: Request = serde_json::from_str(&input).map_err(foreign)?;
                            let choices = if request.cursor == request.text.len()
                                && request.text.starts_with('/')
                                && !request.text.chars().any(char::is_whitespace)
                            {
                                request
                                    .commands
                                    .into_iter()
                                    .filter(|command| command.name.starts_with(&request.text))
                                    .map(|command| Choice {
                                        name: command.name,
                                        generation: command.generation,
                                    })
                                    .collect::<Vec<_>>()
                            } else {
                                vec![]
                            };
                            Ok(Effect::read(Wire::String(
                                serde_json::to_string(&Ok::<_, Error>(choices)).map_err(foreign)?,
                            )))
                        })
                    })
                })
            },
        )
        .await
        .map_err(bridge)?;
    Ok(())
}
pub(super) async fn refresh(
    application: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
) -> Result<()> {
    let plan = {
        let mut state = state.borrow_mut();
        if state.focused_kind() != Some(BufferKind::Editor) {
            return Ok(());
        }
        let window = state.desktop.focused().unwrap();
        let buffer = state.desktop.window(window).unwrap().buffer;
        let editor = &state.pane().editor;
        let text = editor.text.clone();
        let cursor = editor.cursor;
        let commands = state.commands.clone();
        (
            window,
            buffer,
            Request {
                text,
                cursor,
                commands,
            },
        )
    };
    let (window, buffer, request) = plan;
    if !request.text.starts_with('/')
        || request.cursor != request.text.len()
        || request.text.chars().any(char::is_whitespace)
    {
        empty(&mut state.borrow_mut(), None);
        return Ok(());
    }
    if application
        .provider(INTERFACE)
        .await
        .map_err(bridge)?
        .is_none()
    {
        empty(&mut state.borrow_mut(), Some("候选提供者离线"));
        return Ok(());
    }
    let result = tokio::time::timeout(
        Duration::from_millis(250),
        project(application, root, &request),
    )
    .await
    .map_err(|_| Error::Protocol("候选计算超过250ms，输入保持不变".into()))
    .and_then(|result| result);
    let (choices, owner) = match result {
        Ok(result) => result,
        Err(error) => {
            empty(&mut state.borrow_mut(), Some(&error.to_string()));
            return Ok(());
        }
    };
    let _pin = match owner.pin_live().await {
        Ok(pin) => pin,
        Err(_) => {
            empty(&mut state.borrow_mut(), Some("候选提供者已退役"));
            return Ok(());
        }
    };
    let mut seen = BTreeSet::new();
    let mut commands = vec![];
    for choice in choices {
        if !seen.insert(choice.name.clone()) {
            return Err(Error::InvalidOutput("候选包含重复命令".into()));
        }
        let command = request
            .commands
            .iter()
            .find(|command| command.name == choice.name && command.generation == choice.generation)
            .ok_or_else(|| Error::InvalidOutput("候选引用未知或过期命令".into()))?;
        commands.push(command.clone());
    }
    let mut state = state.borrow_mut();
    if state.desktop.focused() != Some(window)
        || state
            .desktop
            .window(window)
            .is_none_or(|window| window.buffer != buffer)
        || state.commands != request.commands
    {
        return Ok(());
    }
    let editor = &state.pane().editor;
    if editor.text != request.text || editor.cursor != request.cursor {
        return Ok(());
    }
    state.completion_owner = Some(owner.identity());
    state.pane().completion.projection = Some(CandidateProjection {
        text: request.text,
        cursor: request.cursor,
        commands,
    });
    Ok(())
}
pub(super) fn empty(state: &mut Ui, message: Option<&str>) {
    let ids = state
        .desktop
        .buffers()
        .filter(|buffer| buffer.content.pane.is_some())
        .map(|buffer| buffer.id)
        .collect::<Vec<_>>();
    for id in ids {
        let pane = state
            .desktop
            .buffer_mut(id)
            .unwrap()
            .content
            .pane
            .as_mut()
            .unwrap();
        pane.completion.projection = Some(CandidateProjection {
            text: pane.editor.text.clone(),
            cursor: pane.editor.cursor,
            commands: vec![],
        });
    }
    if let Some(message) = message {
        state.message = message.into();
    }
    state.sync_candidates();
}
async fn project(
    application: &Application,
    root: &GuestContext,
    request: &Request,
) -> Result<(Vec<Choice>, composition_core::ActivationOwner)> {
    let scope = application
        .scope_in(root, "ui.completion.request", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let owner = scope
            .context()
            .provider_owner(INTERFACE)
            .await
            .map_err(bridge)?;
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let Wire::String(output) = scope
            .call(
                &object,
                "filter",
                vec![Wire::String(serde_json::to_string(request)?)],
            )
            .await
            .map_err(bridge)?
        else {
            return Err(Error::InvalidOutput("候选返回错误类型".into()));
        };
        let choices = serde_json::from_str::<Result<Vec<Choice>>>(&output)??;
        Ok((choices, owner))
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
