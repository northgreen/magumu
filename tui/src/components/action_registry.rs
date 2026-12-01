//! 动作目录独立于Keymap；固定接口由宏生成，参数Schema仍是运行时数据
use composition_compat::{
    Contract, Effect, ExportObject, GuestContext, LocalExecutor, Method, Object, ObjectRef, Shape,
    TypedEffect, Value, component_interface,
};
use magumu_agent::{Application, Error, Result};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};
/// 动作目录的稳定接口身份；不由Keymap定义反向推导
pub const INTERFACE: &str = "ui.actions/v3";
pub use super::scene_actions::NodeEvent;
pub(crate) fn reference(id: &str) -> (&str, u32) {
    id.rsplit_once('@')
        .and_then(|(name, version)| version.parse().ok().map(|version| (name, version)))
        .unwrap_or((id, 1))
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
/// 动作的公开Schema；注册不授予任意业务操作权限
pub struct Descriptor {
    /// 带命名空间的动作身份，不含@版本后缀
    pub id: String,
    /// 面向用户的可读名称；调用仍使用稳定id。
    #[serde(default)]
    pub name: String,
    /// 可用范围：global、window或agent。
    #[serde(default = "default_scope")]
    pub scope: String,
    /// 面向用户的用途说明
    pub description: String,
    /// 非零公开版本；与注册owner代次分开核对
    pub version: u32,
    /// 单次调用参数形状
    pub parameters: Shape,
    /// parameters引用的名义类型定义
    #[serde(default)]
    pub types: BTreeMap<String, Shape>,
}
fn default_scope() -> String {
    "window".into()
}
impl Descriptor {
    /// 这是用户动作参数的动态校验模型，不是另一个对外服务或手写调用分派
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
impl super::registrations::OwnedRegistration for Entry {
    fn identity(&self) -> composition_core::BindingId {
        self.owner.identity()
    }
}
#[derive(Clone, Default)]
pub(crate) struct Directory {
    pub commands: Rc<RefCell<Vec<crate::SlashCommand>>>,
    pub generation: Rc<Cell<u64>>,
    pub entries: Rc<super::registrations::Registrations<String, Entry>>,
    pub busy: Rc<RefCell<BTreeSet<String>>>,
    pub queued: Rc<RefCell<BTreeSet<String>>>,
    pub tasks: Rc<RefCell<BTreeMap<String, tokio::task::JoinHandle<()>>>>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
/// 固定到原窗口和内容的动作请求；异步派发后仍须复核原目标
pub struct Invocation {
    /// 可选场景点击来源，不授予节点操作能力
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<NodeEvent>,
    /// 动作身份
    pub action: String,
    /// 公开动作版本
    pub version: u32,
    /// 受Descriptor校验的无能力JSON参数
    pub arguments: serde_json::Value,
    /// 原焦点Window身份
    pub window: Option<u64>,
    /// 原绑定Buffer身份
    pub buffer: Option<u64>,
    /// 原关联agent身份
    pub agent: Option<u64>,
}
/// 返回宏生成的动作目录契约，不执行发现或注册
pub fn contract() -> Contract {
    ActionRegistry::contract()
}
/// 返回动作处理器契约；与动态参数Schema校验分离
pub fn handler_contract() -> Contract {
    RegisteredAction::contract()
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
/// 同动作/窗口非重入的处理器门面；取消或返回时由Busy守卫释放占用
pub struct RegisteredAction {
    busy: Rc<RefCell<BTreeSet<String>>>,
    delegate: RegisteredActionClient,
}
#[component_interface(namespace = "ui", name = "action_handler", version = 2)]
impl RegisteredAction {
    /// 在调用者上下文内转交请求；同动作/窗口已有调用时返回InvalidOperation
    ///
    /// 跨await仅持占用守卫和拥有型客户端，不持Ui借用；委派错误原样返回
    pub async fn invoke(
        &self,
        context: GuestContext,
        request: Invocation,
    ) -> composition_compat::Result<String> {
        let key = format!(
            "{}:{:?}",
            request.action,
            request.window.map(crate::framework::WindowId)
        );
        if !self.busy.borrow_mut().insert(key.clone()) {
            return Err(foreign("动作正在执行"));
        }
        let _busy = super::action_dispatch::Busy {
            entries: self.busy.clone(),
            key,
        };
        self.delegate.in_context(context).invoke(request).await
    }
}
#[derive(composition_host::Component)]
#[component(initialize=initialize_registry)]
struct ActionRegistry {
    #[input]
    directory: Directory,
    #[input]
    executor: LocalExecutor,
}
#[component_interface(namespace = "ui", name = "actions", version = 3)]
impl ActionRegistry {
    pub fn snapshot(&self) -> composition_compat::Result<Vec<Descriptor>> {
        let mut descriptors = self
            .directory
            .entries
            .borrow()
            .values()
            .map(|entry| entry.descriptor.clone())
            .collect::<Vec<_>>();
        descriptors.extend(crate::actions::descriptors());
        descriptors.extend(
            self.directory
                .commands
                .borrow()
                .iter()
                .map(|command| Descriptor {
                    id: format!("command:{}", command.name),
                    name: command.name.clone(),
                    scope: "agent".into(),
                    description: command.description.clone(),
                    version: 1,
                    parameters: Shape::Dynamic,
                    types: BTreeMap::new(),
                }),
        );
        Ok(descriptors)
    }
    pub fn register(
        &self,
        caller: GuestContext,
        mut descriptor: Descriptor,
        handler: ObjectRef<RegisteredAction>,
    ) -> composition_compat::Result<TypedEffect<()>> {
        if descriptor.name.is_empty() {
            descriptor.name = crate::command_panel::action_name(&descriptor.id);
        }
        validate_descriptor(&self.directory, &descriptor, &caller)?;
        descriptor.argument_contract().validate()?;
        let id = descriptor.id.clone();
        let identity = caller.identity();
        let delegate = RegisteredActionClient::new(handler.object, caller.clone())?;
        let handler = Rc::new(RegisteredAction {
            busy: self.directory.busy.clone(),
            delegate,
        })
        .export(&self.executor, caller.clone())?;
        self.directory.entries.insert(
            id.clone(),
            Entry {
                descriptor,
                owner: caller.core_owner(),
                handler,
            },
            &caller,
        )?;
        self.directory
            .generation
            .set(self.directory.generation.get().wrapping_add(1));
        let directory = self.directory.clone();
        Ok(TypedEffect::new(
            (),
            Box::new(move |_| {
                Box::pin(async move {
                    if directory.entries.remove_owned(&id, identity) {
                        directory
                            .generation
                            .set(directory.generation.get().wrapping_add(1));
                    }
                    Ok(())
                })
            }),
        ))
    }
}
fn validate_descriptor(
    directory: &Directory,
    descriptor: &Descriptor,
    caller: &GuestContext,
) -> composition_compat::Result<()> {
    if descriptor.id.is_empty()
        || descriptor.name.trim().is_empty()
        || descriptor.name.len() > 256
        || !matches!(descriptor.scope.as_str(), "global" | "window" | "agent")
        || descriptor.description.trim().is_empty()
        || !descriptor.id.contains('.')
        || !descriptor
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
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
    if directory.entries.borrow().contains_key(&descriptor.id)
        && !directory.entries.can_replace(&descriptor.id, caller)
    {
        return Err(foreign("Action已注册"));
    }
    Ok(())
}
pub(super) async fn install(
    app: &Application,
    root: &GuestContext,
    directory: Directory,
) -> Result<()> {
    app.interfaces()
        .declare_contract(handler_contract())
        .map_err(|error| Error::Protocol(error.to_string()))?;
    app.install_in::<ActionRegistry>(
        root,
        ActionRegistryInputs {
            directory,
            executor: app.executor(),
        },
    )
    .await
    .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(())
}
async fn initialize_registry(
    instance: ActionRegistry,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<ActionRegistry> {
    register_cleanup(&owner, &executor, instance.directory.tasks.clone()).await?;
    Ok(instance)
}
type Tasks = Rc<RefCell<BTreeMap<String, tokio::task::JoinHandle<()>>>>;
async fn register_cleanup(
    owner: &GuestContext,
    executor: &LocalExecutor,
    tasks: Tasks,
) -> composition_compat::Result<()> {
    let cleanup = executor.endpoint(move |_, _| {
        let tasks = tasks.clone();
        Box::pin(async move {
            Ok(Effect::new(
                Value::Null,
                Box::new(move |_| Box::pin(cancel_tasks(tasks))),
            ))
        })
    })?;
    owner.invoke(cleanup, Value::Null).await?;
    Ok(())
}
async fn cancel_tasks(tasks: Tasks) -> composition_compat::Result<()> {
    let tasks = std::mem::take(&mut *tasks.borrow_mut());
    for task in tasks.values() {
        task.abort();
    }
    for task in tasks.into_values() {
        let _ = task.await;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::InterfaceId;
    #[test]
    fn generated_action_registry_and_handler_keep_previous_contracts() {
        let id = InterfaceId {
            namespace: "ui".into(),
            name: "action_handler".into(),
            major: 2,
        };
        let mut handler = Contract {
            interface: id.clone(),
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "invoke".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::String,
                },
            )]),
        };
        let mut registry = Contract {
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
                        arguments: vec![Shape::String, Shape::Object(id)],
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
        };
        use composition_compat::ComponentValue;
        registry.interface.major = 2;
        registry.methods.get_mut("register").unwrap().arguments[0] =
            Descriptor::shape(&mut registry.types);
        registry.methods.get_mut("snapshot").unwrap().output =
            Vec::<Descriptor>::shape(&mut registry.types);
        handler.methods.get_mut("invoke").unwrap().arguments =
            vec![Invocation::shape(&mut handler.types)];
        assert_eq!(
            contract().fingerprint().unwrap(),
            registry.fingerprint().unwrap()
        );
        assert_eq!(
            handler_contract().fingerprint().unwrap(),
            handler.fingerprint().unwrap()
        );
    }
}
