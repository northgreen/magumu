//! 候选策略通过core计算，Desktop保存窗口局部选择；候选始终只补全、不执行
use crate::{SlashCommand, Ui, commands::CandidateProjection};
use composition_compat::{
    Contract, Effect, ExportObject, GuestContext, Value as Wire,
    component_interface,
};
use composition_host::Application;
use magumu_session_api::{Error, Result};
mod refresh;
pub(crate) use refresh::{Refresh, defer_key, dismiss, pending};
pub(super) use refresh::{drain, invalidate, schedule};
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
    refresh::install(application, root).await?;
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
        state.notify(crate::notifications::Level::Info, message);
    }
    state.sync_candidates();
}
