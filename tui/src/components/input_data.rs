//! 原生收键接口保留Crossterm类型；只有组件边界映射到稳定的终端事件DTO
use super::{
    data_tree::DataTree,
    desktop::InputAction,
    events::{Key, Mouse},
};
use composition_compat::{ComponentValue, Result, Shape, Value};
use std::collections::BTreeMap;

#[derive(ComponentValue)]
#[component_value(name = "ui.input.action", version = 2)]
enum Action {
    Invoke { action: String, args: DataTree },
    ConfigureKeymap(crate::keymap::Config),
    Key(Key),
    Paste(String),
    Mouse(Mouse),
    Snapshot(Box<magumu_orchestration::Snapshot>),
    TextDeltas(Vec<magumu_orchestration::Event>),
    Prepare { width: u16, height: u16 },
    Notice(String),
    State,
}
impl ComponentValue for InputAction {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        Action::shape(types)
    }
    fn into_value(self) -> Result<Value> {
        let action = match self {
            Self::Invoke { action, args } => Action::Invoke {
                action,
                args: DataTree(args),
            },
            Self::ConfigureKeymap(config) => Action::ConfigureKeymap(config),
            Self::Key(key) => Action::Key(Key::checked(key)?),
            Self::Paste(text) => Action::Paste(text),
            Self::Mouse(mouse) => Action::Mouse(Mouse::checked(mouse)?),
            Self::Snapshot(snapshot) => Action::Snapshot(snapshot),
            Self::TextDeltas(events) => Action::TextDeltas(events),
            Self::Prepare { width, height } => {
                Action::Prepare { width, height }
            }
            Self::Notice(text) => Action::Notice(text),
            Self::State => Action::State,
        };
        action.into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        Ok(match Action::from_value(value)? {
            Action::Invoke { action, args } => Self::Invoke {
                action,
                args: args.0,
            },
            Action::ConfigureKeymap(config) => Self::ConfigureKeymap(config),
            Action::Key(key) => Self::Key(key.try_into()?),
            Action::Paste(text) => Self::Paste(text),
            Action::Mouse(mouse) => Self::Mouse(mouse.into()),
            Action::Snapshot(snapshot) => Self::Snapshot(snapshot),
            Action::TextDeltas(events) => Self::TextDeltas(events),
            Action::Prepare { width, height } => {
                Self::Prepare { width, height }
            }
            Action::Notice(text) => Self::Notice(text),
            Action::State => Self::State,
        })
    }
}

#[derive(ComponentValue)]
#[component_value(name = "ui.editor.request", version = 2)]
struct EditorRequestData {
    editor: crate::Editor,
    key: Key,
    workspace: Option<magumu_orchestration::protocol::PathValue>,
    submit_on_enter: bool,
}
impl ComponentValue for super::editor::EditorRequest {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        EditorRequestData::shape(types)
    }
    fn into_value(self) -> Result<Value> {
        EditorRequestData {
            editor: self.editor,
            key: Key::checked(self.key)?,
            workspace: self.workspace.map(Into::into),
            submit_on_enter: self.submit_on_enter,
        }
        .into_value()
    }
    fn from_value(value: Value) -> Result<Self> {
        let value = EditorRequestData::from_value(value)?;
        Ok(Self {
            editor: value.editor,
            key: value.key.try_into()?,
            workspace: value.workspace.map(TryInto::try_into).transpose()?,
            submit_on_enter: value.submit_on_enter,
        })
    }
}
