//! 编辑策略是纯数据组件，文本/光标最终由Desktop按版本提交
use crate::{BufferKind, Editor};
use composition_compat::{
    Contract, Effect, GuestContext, InterfaceId, Method, Object, Shape, Value as Wire,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use next_agent::{Application, Error, Result};
use std::collections::BTreeMap;
pub const INTERFACE: &str = "ui.editor/v1";
/// v1适配器只接收规范化的语义编辑事件，不再让用户键位影响旧策略行为
pub(super) fn legacy_event(
    action: &str,
    args: &serde_json::Value,
    fallback: KeyEvent,
) -> Result<KeyEvent> {
    let code = match action {
        "edit.submit" => KeyCode::Enter,
        "edit.newline" => return Ok(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)),
        "edit.backspace" => KeyCode::Backspace,
        "edit.delete" => KeyCode::Delete,
        "edit.left" => KeyCode::Left,
        "edit.right" => KeyCode::Right,
        "edit.home" => KeyCode::Home,
        "edit.end" => KeyCode::End,
        "edit.up" => KeyCode::Up,
        "edit.down" => KeyCode::Down,
        "edit.history.previous" => return Ok(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT)),
        "edit.history.next" => return Ok(KeyEvent::new(KeyCode::Down, KeyModifiers::ALT)),
        "edit.complete" => KeyCode::Tab,
        "edit.insert" => {
            let text = args
                .get("text")
                .and_then(|value| value.as_str())
                .ok_or_else(|| Error::InvalidArguments("insert.text".into()))?;
            if text.chars().count() != 1 {
                return Err(Error::InvalidArguments(
                    "旧编辑策略只支持单字符动作，批量文本请使用Paste".into(),
                ));
            }
            KeyCode::Char(text.chars().next().unwrap())
        }
        _ => return Ok(fallback),
    };
    Ok(KeyEvent::new(code, KeyModifiers::NONE))
}
pub fn contract() -> Contract {
    Contract {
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
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorRequest {
    pub editor: Editor,
    pub key: KeyEvent,
    pub workspace: Option<String>,
    pub submit_on_enter: bool,
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorReply {
    pub editor: Editor,
    pub submit: Option<String>,
    pub scroll: i16,
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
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
        .provide_in(
            root,
            contract(),
            vec![next_agent::components::workspace::INTERFACE.into()],
            move |owner, executor| {
                let state = state.clone();
                Box::pin(async move {
                    let cleanup = executor.endpoint(move |_, _| {
                        let state = state.clone();
                        Box::pin(async move {
                            Ok(Effect::new(
                                Wire::Null,
                                Box::new(move |_| {
                                    Box::pin(async move {
                                        state.borrow_mut().external_editor = true;
                                        Ok(())
                                    })
                                }),
                            ))
                        })
                    })?;
                    owner.invoke(cleanup, Wire::Null).await?;
                    let workspace = owner
                        .require_object(next_agent::components::workspace::INTERFACE)
                        .await?;
                    Object::export(&executor, owner, contract(), move |context, _, mut args| {
                        let workspace = workspace.clone();
                        Box::pin(async move {
                            let Wire::String(input) = args.remove(0) else {
                                unreachable!()
                            };
                            let mut request: EditorRequest =
                                serde_json::from_str(&input).map_err(foreign)?;
                            let output = async {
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
                                            let Wire::String(output) = workspace
                                                .invoke(
                                                    &context,
                                                    "complete",
                                                    vec![
                                                        Wire::String(root.clone()),
                                                        Wire::String(prefix.into()),
                                                    ],
                                                )
                                                .await
                                                .map_err(bridge)?
                                            else {
                                                return Err(Error::Protocol(
                                                    "文件补全返回错误类型".into(),
                                                ));
                                            };
                                            if let Some(value) =
                                                serde_json::from_str::<Result<Option<String>>>(
                                                    &output,
                                                )??
                                            {
                                                let cut = request.editor.text.len() - prefix.len();
                                                request.editor.text = format!(
                                                    "{}{}",
                                                    &request.editor.text[..cut],
                                                    value
                                                );
                                                request.editor.cursor = request.editor.text.len();
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                                Ok::<_, Error>(EditorReply {
                                    editor: request.editor,
                                    submit,
                                    scroll,
                                })
                            }
                            .await;
                            Ok(Effect::read(Wire::String(
                                serde_json::to_string(&output).map_err(foreign)?,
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
pub(super) async fn legacy_key(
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
        let workspace = state
            .agent()
            .map(|agent| agent.workspace.to_string_lossy().into_owned());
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
        let Wire::String(output) = scope
            .call(
                &object,
                "key",
                vec![Wire::String(serde_json::to_string(&request)?)],
            )
            .await
            .map_err(bridge)?
        else {
            return Err(Error::Protocol("编辑组件返回错误类型".into()));
        };
        let reply = serde_json::from_str::<Result<EditorReply>>(&output)??;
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
    let expected = request.editor.history.len() + usize::from(appended.is_some());
    if reply.editor.history.len() != expected
        || !reply
            .editor
            .history
            .iter()
            .take(request.editor.history.len())
            .eq(request.editor.history.iter())
        || appended.is_some_and(|text| reply.editor.history.last() != Some(text))
    {
        return Err(Error::InvalidOutput(
            "编辑策略不能删除或改写输入历史".into(),
        ));
    }
    Ok(())
}
