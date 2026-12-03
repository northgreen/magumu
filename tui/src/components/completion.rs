//! 候选策略通过core计算，Desktop保存窗口局部选择；候选始终只补全、不执行
use crate::{BufferKind, SlashCommand, Ui, commands::CandidateProjection};
use composition_compat::{
    Contract, Effect, ExportObject, GuestContext, Value as Wire,
    component_interface,
};
use magumu_orchestration::{Application, Error, Result};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc, time::Duration};
/// 可替换命令候选策略的稳定接口
pub const INTERFACE: &str = "ui.completion/v3";
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_completion_keeps_previous_wire_contract() {
        let mut previous = Contract {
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
        };
        use composition_compat::ComponentValue;
        previous.interface.major = 3;
        let mut types = BTreeMap::new();
        previous.methods.get_mut("filter").unwrap().arguments =
            vec![Request::shape(&mut types)];
        previous.methods.get_mut("filter").unwrap().output =
            Result::<Vec<Choice>>::shape(&mut types);
        previous.types = types;
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
/// 返回候选过滤契约，不包含执行方法
pub fn contract() -> Contract {
    CompletionPolicy::contract()
}
#[derive(composition_host::Component)]
#[component(initialize=initialize_completion)]
struct CompletionPolicy {
    #[inject]
    desktop: super::control::ControlClient,
}
async fn initialize_completion(
    instance: CompletionPolicy,
    owner: GuestContext,
    executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<CompletionPolicy> {
    let desktop = instance.desktop.clone();
    let cleanup = executor.endpoint(move |_, _| {
        let desktop = desktop.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Wire::Null,
                Box::new(move |context| {
                    Box::pin(mark_completion_offline(desktop, context))
                }),
            ))
        })
    })?;
    owner.invoke(cleanup, Wire::Null).await?;
    Ok(instance)
}
async fn mark_completion_offline(
    desktop: super::control::ControlClient,
    context: GuestContext,
) -> composition_compat::Result<()> {
    desktop.in_context(context).completion_offline().await
}
#[component_interface(namespace = "ui", name = "completion", version = 3)]
impl CompletionPolicy {
    pub fn filter(
        &self,
        request: Request,
    ) -> composition_compat::Result<Result<Vec<Choice>>> {
        let choices = if request.cursor == request.text.len()
            && request.text.starts_with('/')
            && !request.text.chars().any(char::is_whitespace)
        {
            let mut commands = request
                .commands
                .into_iter()
                .filter_map(|command| {
                    let (rank, _) = crate::commands::matcher::matches(
                        &request.text,
                        &command.name,
                    )?;
                    Some((rank, command))
                })
                .collect::<Vec<_>>();
            commands.sort_by(|a, b| a.0.cmp(&b.0));
            commands
                .into_iter()
                .map(|(_, command)| Choice {
                    name: command.name,
                    generation: command.generation,
                })
                .collect::<Vec<_>>()
        } else {
            vec![]
        };
        Ok(Ok(choices))
    }
}
#[derive(
    Clone,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.completion.request", version = 3)]
#[serde(deny_unknown_fields)]
/// 固定文本、字节光标和同一目录快照的候选请求
pub struct Request {
    /// 当前草稿，不由策略修改
    pub text: String,
    /// UTF-8字节光标；只在首个命令词尾补全
    pub cursor: usize,
    /// 当前目录快照，返回引用必须属于此集合
    pub commands: Vec<SlashCommand>,
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.completion.choice", version = 2)]
/// 原目录快照内的命令引用，不携带替代命令文本或执行能力
pub struct Choice {
    /// 完整命令词
    pub name: String,
    /// 原注册代次，提交前再次匹配
    pub generation: u64,
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("候选组件：{error}"))
}
pub(super) async fn install(
    application: &Application,
    root: &GuestContext,
) -> Result<()> {
    application
        .install_in::<CompletionPolicy>(root, CompletionPolicyInputs {})
        .await
        .map_err(bridge)?;
    Ok(())
}
pub(super) async fn refresh(
    application: &Application,
    root: &GuestContext,
    state: &Rc<RefCell<Ui>>,
) -> Result<()> {
    {
        let state = state.borrow();
        if state.focused_kind() != Some(BufferKind::Editor) {
            return Ok(());
        }
        let editor = &state.pane_ref().unwrap().editor;
        if !editor.text.starts_with('/')
            || editor.cursor != editor.text.len()
            || editor.text.chars().any(char::is_whitespace)
        {
            return Ok(());
        }
    }
    let provider = application.provider(INTERFACE).await.map_err(bridge)?;
    if provider.is_some() && provider == state.borrow().native_completion {
        // 内置匹配是纯本地操作，不创建Scope或编码整份命令目录。
        let mut state = state.borrow_mut();
        state.pane().completion.projection = None;
        state.completion_owner = provider;
        return Ok(());
    }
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
    if provider.is_none() {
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
            .find(|command| {
                command.name == choice.name
                    && command.generation == choice.generation
            })
            .ok_or_else(|| {
                Error::InvalidOutput("候选引用未知或过期命令".into())
            })?;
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
        let client = CompletionPolicyClient::new(object, scope.context())
            .map_err(bridge)?;
        let choices =
            client.filter(request.clone()).await.map_err(bridge)??;
        Ok((choices, owner))
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
