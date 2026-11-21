//! 动作目录独立于Keymap；本地可信动作与外部命令共享身份/调用入口
use composition_compat::{
    Contract, Effect, GuestContext, InterfaceId, Method, Object, Shape, Value,
};
use next_agent::{Application, Error, Result};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
pub const INTERFACE: &str = "ui.actions/v1";
pub use super::scene_actions::NodeEvent;
pub(crate) fn reference(id: &str) -> (&str, u32) {
    id.rsplit_once('@')
        .and_then(|(name, version)| version.parse().ok().map(|version| (name, version)))
        .unwrap_or((id, 1))
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Descriptor {
    pub id: String,
    pub description: String,
    pub version: u32,
    pub parameters: Shape,
    #[serde(default)]
    pub types: BTreeMap<String, Shape>,
}
impl Descriptor {
    pub fn argument_contract(&self) -> Contract {
        Contract {
            interface: handler_contract().interface,
            types: self.types.clone(),
            methods: BTreeMap::from([(
                "args".into(),
                Method {
                    arguments: vec![self.parameters.clone()],
                    output: Shape::Null,
                },
            )]),
        }
    }
}
#[derive(Clone)]
pub(crate) struct Entry {
    pub descriptor: Descriptor,
    pub owner: composition_core::ActivationOwner,
    pub handler: Object,
}
#[derive(Clone, Default)]
pub(crate) struct Directory {
    pub commands: Rc<RefCell<Vec<crate::SlashCommand>>>,
    pub generation: Rc<std::cell::Cell<u64>>,
    pub entries: Rc<RefCell<BTreeMap<String, Entry>>>,
    pub busy: Rc<RefCell<std::collections::BTreeSet<String>>>,
    pub queued: Rc<RefCell<std::collections::BTreeSet<String>>>,
    pub tasks: Rc<RefCell<BTreeMap<String, tokio::task::JoinHandle<()>>>>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invocation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<NodeEvent>,
    pub action: String,
    pub version: u32,
    pub arguments: serde_json::Value,
    pub window: Option<u64>,
    pub buffer: Option<u64>,
    pub agent: Option<u64>,
}
pub fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "ui".into(),
            name: "actions".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "register".into(),
                Method {
                    arguments: vec![Shape::String, Shape::Object(handler_contract().interface)],
                    output: Shape::Null,
                },
            ),
            (
                "snapshot".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            ),
        ]),
    }
}
pub fn handler_contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "ui".into(),
            name: "action_handler".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "invoke".into(),
            Method {
                arguments: vec![Shape::String],
                output: Shape::String,
            },
        )]),
    }
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
pub(super) async fn install(
    app: &Application,
    root: &GuestContext,
    directory: Directory,
) -> Result<()> {
    app.interfaces()
        .declare_contract(handler_contract())
        .map_err(|error| Error::Protocol(error.to_string()))?;
    app.provide_in(root, contract(), vec![], move |owner, executor| {
        let directory = directory.clone();
        Box::pin(async move {
            let tasks = directory.tasks.clone();
            let cleanup = executor.endpoint(move |_, _| {
                let tasks = tasks.clone();
                Box::pin(async move {
                    Ok(Effect::new(
                        Value::Null,
                        Box::new(move |_| {
                            Box::pin(async move {
                                let tasks = std::mem::take(&mut *tasks.borrow_mut());
                                for task in tasks.values() {
                                    task.abort();
                                }
                                for task in tasks.into_values() {
                                    let _ = task.await;
                                }
                                Ok(())
                            })
                        }),
                    ))
                })
            })?;
            owner.invoke(cleanup, Value::Null).await?;
            let local = executor.clone();
            Object::export(
                &executor,
                owner,
                contract(),
                move |caller, method, mut args| {
                    let directory = directory.clone();
                    let executor = local.clone();
                    Box::pin(async move {
                        if method == "snapshot" {
                            let mut descriptors = directory
                                .entries
                                .borrow()
                                .values()
                                .map(|entry| entry.descriptor.clone())
                                .collect::<Vec<_>>();
                            descriptors.extend(crate::actions::descriptors());
                            descriptors.extend(directory.commands.borrow().iter().map(|command| {
                                Descriptor {
                                    id: format!("command:{}", command.name),
                                    description: command.description.clone(),
                                    version: 1,
                                    parameters: Shape::Dynamic,
                                    types: BTreeMap::new(),
                                }
                            }));
                            return Ok(Effect::read(Value::String(
                                serde_json::to_string(&descriptors).map_err(foreign)?,
                            )));
                        }
                        let Value::String(input) = args.remove(0) else {
                            unreachable!()
                        };
                        let descriptor: Descriptor =
                            serde_json::from_str(&input).map_err(foreign)?;
                        if descriptor.id.is_empty()
                            || descriptor.description.trim().is_empty()
                            || !descriptor.id.contains('.')
                            || !descriptor.id.chars().all(|character| {
                                character.is_ascii_alphanumeric() || "._-".contains(character)
                            })
                            || descriptor.id.len() > 128
                            || descriptor.version == 0
                            || descriptor.description.len() > 512
                            || descriptor.id.starts_with("ui.")
                            || descriptor.id.starts_with("edit.")
                            || descriptor.id.starts_with("agent.")
                            || crate::actions::descriptors()
                                .iter()
                                .any(|native| native.id == descriptor.id)
                        {
                            return Err(foreign("无效或保留Action身份"));
                        }
                        if directory.entries.borrow().len() >= 256 {
                            return Err(foreign("动作目录最多256项"));
                        }
                        if directory.entries.borrow().contains_key(&descriptor.id) {
                            return Err(foreign("Action已注册"));
                        }
                        descriptor.argument_contract().validate()?;
                        let Value::Object(handler) = args.remove(0) else {
                            unreachable!()
                        };
                        let id = descriptor.id.clone();
                        let identity = caller.identity();
                        let busy = directory.busy.clone();
                        let handler = Object::export(
                            &executor,
                            caller.clone(),
                            handler_contract(),
                            move |context, _, args| {
                                let busy = busy.clone();
                                let handler = handler.clone();
                                Box::pin(async move {
                                    let Some(Value::String(input)) = args.first() else {
                                        return Err(foreign("动作调用参数类型错误"));
                                    };
                                    let request: Invocation =
                                        serde_json::from_str(input).map_err(foreign)?;
                                    let key = format!(
                                        "{}:{:?}",
                                        request.action,
                                        request.window.map(crate::framework::WindowId)
                                    );
                                    if !busy.borrow_mut().insert(key.clone()) {
                                        return Err(foreign("动作正在执行"));
                                    }
                                    let _busy = super::action_dispatch::Busy { entries: busy, key };
                                    let result = handler.invoke(&context, "invoke", args).await?;
                                    Ok(Effect::read(result))
                                })
                            },
                        )?;
                        directory.entries.borrow_mut().insert(
                            id.clone(),
                            Entry {
                                descriptor,
                                owner: caller.core_owner(),
                                handler,
                            },
                        );
                        directory
                            .generation
                            .set(directory.generation.get().wrapping_add(1));
                        Ok(Effect::new(
                            Value::Null,
                            Box::new(move |_| {
                                Box::pin(async move {
                                    if directory
                                        .entries
                                        .borrow()
                                        .get(&id)
                                        .is_some_and(|entry| entry.owner.identity() == identity)
                                    {
                                        directory.entries.borrow_mut().remove(&id);
                                        directory
                                            .generation
                                            .set(directory.generation.get().wrapping_add(1));
                                    }
                                    Ok(())
                                })
                            }),
                        ))
                    })
                },
            )
        })
    })
    .await
    .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(())
}
