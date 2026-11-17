use super::authority::Authority;
use crate::framework::*;
use composition_compat::{
    Contract, Effect, Error, InterfaceId, LocalExecutor, Method, Object, Result, Shape,
    Value as Wire,
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
fn id() -> InterfaceId {
    InterfaceId {
        namespace: "ui".into(),
        name: "window".into(),
        major: 1,
    }
}
fn contract() -> Contract {
    Contract {
        interface: id(),
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "close".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            ),
            (
                "focus".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            ),
            (
                "dock".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            ),
            (
                "float".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::Null,
                },
            ),
            (
                "viewport".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            ),
            (
                "set_viewport".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::Null,
                },
            ),
            (
                "split".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::Object(id()),
                },
            ),
        ]),
    }
}
fn error(error: impl std::fmt::Display) -> Error {
    Error::InvalidOperation(error.to_string())
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Split {
    axis: Axis,
    size: SplitSize,
}
pub(super) fn export(
    executor: &LocalExecutor,
    authority: Authority,
    window: WindowId,
    expected: BufferId,
    temporary: Rc<RefCell<Vec<WindowId>>>,
) -> Result<Object> {
    let local = executor.clone();
    Object::export_owner(
        executor,
        authority.code.clone(),
        contract(),
        move |caller, method, mut args| {
            let authority = authority.clone();
            let executor = local.clone();
            let temporary = temporary.clone();
            Box::pin(async move {
                let _lease = authority.pin(&caller).await?;
                let mut state = authority.state.borrow_mut();
                if state
                    .desktop
                    .window(window)
                    .is_none_or(|window| window.buffer != expected)
                {
                    return Err(Error::Core(composition_core::Error::StaleActivation));
                }
                match method.as_str() {
                    "viewport" => {
                        return Ok(Effect::read(Wire::String(
                            serde_json::to_string(&state.desktop.window(window).unwrap().viewport)
                                .map_err(error)?,
                        )));
                    }
                    "close" => {
                        state.close_window(window).map_err(error)?;
                    }
                    "focus" => {
                        if caller.is_cleanup() {
                            return Err(error("清理期间不能抢占焦点"));
                        }
                        state.focus_window(window).map_err(error)?;
                    }
                    "dock" => {
                        state.desktop.dock(window).map_err(error)?;
                    }
                    "float" => {
                        if caller.is_cleanup() {
                            return Err(error("清理期间不能创建浮层"));
                        }
                        let Wire::String(input) = args.remove(0) else {
                            unreachable!()
                        };
                        let placement: FloatPlacement =
                            serde_json::from_str(&input).map_err(error)?;
                        state.desktop.set_float(window, placement).map_err(error)?;
                    }
                    "set_viewport" => {
                        let Wire::String(input) = args.remove(0) else {
                            unreachable!()
                        };
                        let view: Viewport = serde_json::from_str(&input).map_err(error)?;
                        let buffer = state
                            .desktop
                            .buffer(state.desktop.window(window).unwrap().buffer)
                            .unwrap();
                        if let Some(pane) = &buffer.content.pane
                            && (!pane.editor.text.is_char_boundary(view.cursor)
                                || view.cursor > pane.editor.text.len())
                        {
                            return Err(error("光标不是有效UTF-8边界"));
                        }
                        *state.desktop.viewport_mut(window).map_err(error)? = view;
                        if state.desktop.focused() == Some(window) {
                            state.sync_focus();
                        }
                    }
                    "split" => {
                        if caller.is_cleanup() {
                            return Err(error("清理期间不能创建窗口"));
                        }
                        let Wire::String(input) = args.remove(0) else {
                            unreachable!()
                        };
                        let split: Split = serde_json::from_str(&input).map_err(error)?;
                        let new = state
                            .desktop
                            .split(window, split.axis, split.size)
                            .map_err(error)?;
                        drop(state);
                        authority.touch();
                        return Ok(Effect::read(Wire::Object(export(
                            &executor, authority, new, expected, temporary,
                        )?)));
                    }
                    _ => return Err(Error::UnknownMethod(method)),
                }
                drop(state);
                authority.touch();
                Ok(Effect::read(Wire::Null))
            })
        },
    )
}
