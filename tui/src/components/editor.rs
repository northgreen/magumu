//! 编辑策略是纯数据组件，文本/光标最终由Desktop按版本提交
use crate::{BufferKind, Editor};
use composition_compat::{
    Contract, Effect, ExportObject, GuestContext, Value as Wire,
    component_interface,
};
use composition_host::Application;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use magumu_session_api::{Error, Result};
pub(crate) mod clipboard;
#[cfg(test)]
mod clipboard_tests;
/// 外部语义编辑策略接口；本地编辑不逐键创建RPC
pub const INTERFACE: &str = "ui.editor/v2";
#[cfg(test)]
mod contract_tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_editor_keeps_previous_wire_contract() {
        let mut previous = Contract {
            interface: InterfaceId {
                namespace: "ui".into(),
                name: "editor".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "key".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::String,
                },
            )]),
        };
        use composition_compat::ComponentValue;
        previous.interface.major = 2;
        let mut types = BTreeMap::new();
        previous.methods.get_mut("key").unwrap().arguments =
            vec![EditorRequest::shape(&mut types)];
        previous.methods.get_mut("key").unwrap().output =
            Result::<EditorReply>::shape(&mut types);
        previous.types = types;
        assert_eq!(
            contract().fingerprint().unwrap(),
            previous.fingerprint().unwrap()
        );
    }
}
#[derive(composition_host::Component)]
#[component(initialize=initialize_editor)]
struct EditorPolicy {
    #[inject]
    workspace:
        magumu_session_api::components::workspace::WorkspaceServiceClient,
    #[input]
    state: std::rc::Rc<std::cell::RefCell<crate::Ui>>,
}
async fn initialize_editor(
    instance: EditorPolicy,
    owner: GuestContext,
    executor: composition_compat::LocalExecutor,
) -> composition_compat::Result<EditorPolicy> {
    let state = instance.state.clone();
    let cleanup = executor.endpoint(move |_, _| {
        let state = state.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Wire::Null,
                Box::new(move |_| {
                    state.borrow_mut().external_editor = true;
                    Box::pin(async { Ok(()) })
                }),
            ))
        })
    })?;
    owner.invoke(cleanup, Wire::Null).await?;
    Ok(instance)
}
#[component_interface(namespace = "ui", name = "editor", version = 2)]
impl EditorPolicy {
    pub async fn key(
        &self,
        context: GuestContext,
        request: EditorRequest,
    ) -> composition_compat::Result<Result<EditorReply>> {
        Ok(self.apply_key(context, request).await)
    }
}
impl EditorPolicy {
    async fn apply_key(
        &self,
        context: GuestContext,
        mut request: EditorRequest,
    ) -> Result<EditorReply> {
        validate(&request.editor)?;
        let mut submit = None;
        let mut scroll = 0;
        let ctrl = request.key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = request.key.modifiers.contains(KeyModifiers::ALT);
        match request.key.code {
            KeyCode::Enter if alt || !request.submit_on_enter => {
                request.editor.insert("\n")
            }
            KeyCode::Enter => submit = Some(request.editor.take()),
            KeyCode::Char(character) if !ctrl => {
                request.editor.insert(&character.to_string())
            }
            KeyCode::Backspace => request.editor.backspace(),
            KeyCode::Delete => request.editor.delete(),
            KeyCode::Left => request.editor.left(),
            KeyCode::Right => request.editor.right(),
            KeyCode::Home => request.editor.home(),
            KeyCode::End => request.editor.end(),
            KeyCode::Up => {
                if request.editor.text.contains('\n') && !alt {
                    request.editor.vertical(false)
                } else {
                    request.editor.previous()
                }
            }
            KeyCode::Down => {
                if request.editor.text.contains('\n') && !alt {
                    request.editor.vertical(true)
                } else {
                    request.editor.next_history()
                }
            }
            KeyCode::PageUp => scroll = -10,
            KeyCode::PageDown => scroll = 10,
            KeyCode::Tab => {
                if let Some(root) = &request.workspace
                    && let Some(prefix) = request
                        .editor
                        .text
                        .split_whitespace()
                        .last()
                        .and_then(|value| value.strip_prefix('@'))
                {
                    let output = self
                        .workspace
                        .in_context(context)
                        .complete(root.clone().into(), prefix.into())
                        .await
                        .map_err(bridge)?;
                    if let Some(value) = output? {
                        let cut = request.editor.text.len() - prefix.len();
                        request.editor.text =
                            format!("{}{}", &request.editor.text[..cut], value);
                        request.editor.cursor = request.editor.text.len();
                    }
                }
            }
            _ => {}
        }
        Ok(EditorReply {
            editor: request.editor,
            submit,
            scroll,
        })
    }
}
/// 外部编辑策略接收规范化的语义事件，用户物理键位不改变策略的动作含义
pub(crate) fn semantic_event(
    action: &str,
    args: &serde_json::Value,
    fallback: KeyEvent,
) -> Result<KeyEvent> {
    let code = match action {
        "edit.submit" => KeyCode::Enter,
        "edit.newline" => {
            return Ok(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT));
        }
        "edit.backspace" => KeyCode::Backspace,
        "edit.delete" => KeyCode::Delete,
        "edit.left" => KeyCode::Left,
        "edit.right" => KeyCode::Right,
        "edit.home" => KeyCode::Home,
        "edit.end" => KeyCode::End,
        "edit.up" => KeyCode::Up,
        "edit.down" => KeyCode::Down,
        "edit.history.previous" => {
            return Ok(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT));
        }
        "edit.history.next" => {
            return Ok(KeyEvent::new(KeyCode::Down, KeyModifiers::ALT));
        }
        "edit.complete" => KeyCode::Tab,
        "edit.insert" => {
            let text = args
                .get("text")
                .and_then(|value| value.as_str())
                .ok_or_else(|| Error::InvalidArguments("insert.text".into()))?;
            if text.chars().count() != 1 {
                return Err(Error::InvalidArguments(
                    "键事件编辑策略只支持单字符动作，批量文本请使用Paste"
                        .into(),
                ));
            }
            KeyCode::Char(text.chars().next().unwrap())
        }
        _ => return Ok(fallback),
    };
    Ok(KeyEvent::new(code, KeyModifiers::NONE))
}
/// 返回语义编辑请求/回复的固定契约
pub fn contract() -> Contract {
    EditorPolicy::contract()
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
/// 可替换编辑策略的拥有型输入，不携带Ui借用
pub struct EditorRequest {
    /// 捕获时的完整编辑快照
    pub editor: Editor,
    /// 由动作映射的规范语义事件，不是用户物理重绑定结果
    pub key: KeyEvent,
    /// 文件补全根目录，不授予任意工作区操作
    pub workspace: Option<std::path::PathBuf>,
    /// Enter是否提交；false时插入换行
    pub submit_on_enter: bool,
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.editor.reply", version = 2)]
/// 候选编辑结果；Desktop复核原Window/Buffer/revision/光标后才提交
pub struct EditorReply {
    /// 候选草稿，历史不可改写
    pub editor: Editor,
    /// 仅明确Enter允许的原文提交
    pub submit: Option<String>,
    /// 垂直滚动增量，单位为屏幕行，负值向上
    pub scroll: i16,
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("编辑组件调用失败：{error}"))
}
pub(super) async fn install(
    application: &Application,
    root: &GuestContext,
    state: std::rc::Rc<std::cell::RefCell<crate::Ui>>,
) -> Result<()> {
    application
        .install_in::<EditorPolicy>(root, EditorPolicyInputs { state })
        .await
        .map_err(bridge)?;
    Ok(())
}
/// 检查UTF-8字节光标与历史索引；非法策略输出返回InvalidOutput
pub fn validate(editor: &Editor) -> Result<()> {
    if editor.cursor > editor.text.len()
        || !editor.text.is_char_boundary(editor.cursor)
        || editor
            .history_index
            .is_some_and(|index| index >= editor.history.len())
    {
        return Err(Error::InvalidOutput("无效编辑光标或历史索引".into()));
    }
    Ok(())
}
pub(super) async fn external_key(
    application: &Application,
    root: &GuestContext,
    state: &std::rc::Rc<std::cell::RefCell<crate::Ui>>,
    event: KeyEvent,
) -> Result<super::desktop::InputReply> {
    let (window, buffer, revision, cursor, request) = {
        let mut state = state.borrow_mut();
        let window = state
            .desktop
            .focused()
            .ok_or_else(|| Error::InvalidTransition("没有焦点窗口".into()))?;
        let buffer = state.desktop.window(window).unwrap().buffer;
        let target = state.desktop.buffer(buffer).unwrap();
        let revision = target.revision;
        let submit_on_enter = target.content.kind == BufferKind::Editor;
        let editor = state.pane().editor.clone();
        let cursor = editor.cursor;
        let workspace = state.agent().map(|agent| agent.workspace.clone());
        (
            window,
            buffer,
            revision,
            cursor,
            EditorRequest {
                editor,
                key: event,
                workspace,
                submit_on_enter,
            },
        )
    };
    let scope = application
        .scope_in(root, "ui.editor.request", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let client =
            EditorPolicyClient::new(object, scope.context()).map_err(bridge)?;
        let reply = client.key(request.clone()).await.map_err(bridge)??;
        validate(&reply.editor)?;
        validate_reply(&request, &reply)?;
        let mut state = state.borrow_mut();
        if state.desktop.focused() != Some(window)
            || state
                .desktop
                .window(window)
                .is_none_or(|window| window.buffer != buffer)
            || state.desktop.buffer(buffer).is_none_or(|buffer| {
                buffer.revision != revision
                    || buffer
                        .content
                        .pane
                        .as_ref()
                        .is_none_or(|pane| pane.editor.cursor != cursor)
            })
        {
            return Err(Error::InvalidTransition(
                "编辑目标已改变，旧结果未提交".into(),
            ));
        }
        let before = state.edit_before();
        state
            .desktop
            .buffer_mut(buffer)
            .unwrap()
            .content
            .pane
            .as_mut()
            .unwrap()
            .editor = reply.editor;
        state.edit_after(before);
        if reply.scroll != 0 {
            state.scroll_focused(reply.scroll.into());
        }
        Ok(reply.submit)
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    let submit = result.and_then(|value| cleanup.map(|_| value))?;
    match submit {
        Some(text) => {
            if state.borrow().desktop.focused() != Some(window) {
                return Err(Error::InvalidTransition(
                    "提交目标窗口已变化，内容保留在输入历史".into(),
                ));
            }
            super::control::execute_text(application, root, state, text).await
        }
        None => Ok(super::control::reply(&state.borrow(), None)),
    }
}
fn validate_reply(request: &EditorRequest, reply: &EditorReply) -> Result<()> {
    if let Some(text) = &reply.submit
        && (!request.submit_on_enter
            || request.key.code != KeyCode::Enter
            || request.key.modifiers.contains(KeyModifiers::ALT)
            || text != &request.editor.text
            || !reply.editor.text.is_empty())
    {
        return Err(Error::InvalidOutput(
            "编辑器只能提交本次明确Enter的原文".into(),
        ));
    }
    let appended = reply.submit.as_ref().filter(|text| !text.trim().is_empty());
    let expected =
        request.editor.history.len() + usize::from(appended.is_some());
    if reply.editor.history.len() != expected
        || !reply
            .editor
            .history
            .iter()
            .take(request.editor.history.len())
            .eq(request.editor.history.iter())
        || appended
            .is_some_and(|text| reply.editor.history.last() != Some(text))
    {
        return Err(Error::InvalidOutput(
            "编辑策略不能删除或改写输入历史".into(),
        ));
    }
    Ok(())
}
