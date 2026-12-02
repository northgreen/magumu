//! 配置声明的受管目录与限域读取能力。
//!
//! 公共catalog只返回Schema。control必须由宿主显式授予；Reader只能读取
//! 绑定时冻结的单段配置，不能接受任意namespace查询或借新实例复活旧授权。
//!
//! 配置字段必须显式标记，不能隐式从类型推导目录依赖：
//! ```compile_fail
//! use composition_config::ConfigRef;
//! use composition_host::Component;
//! #[derive(Component)]
//! struct Missing { settings: ConfigRef<()> }
//! ```
//! 不接受容器包裹配置字段：
//! ```compile_fail
//! use composition_config::ConfigRef;
//! use composition_host::Component;
//! #[derive(Component)]
//! struct Wrapped { #[config] settings: Option<ConfigRef<()>> }
//! ```
//! 本地字段不能使用任意名称查询：
//! ```compile_fail
//! use composition_config::ConfigRef;
//! use composition_host::Component;
//! #[derive(Component)]
//! struct Named { #[config(namespace = "other")] settings: ConfigRef<()> }
//! ```
//! portable字段必须明确声明能力槽，不能夹进纯数据input：
//! ```compile_fail
//! use composition_config::ConfigRef;
//! use composition_host::Component;
//! #[derive(Component)]
//! #[component(portable)]
//! struct MissingSlot { #[config] settings: ConfigRef<()> }
//! ```
use crate::{Application, Component};
use composition_compat::{
    Data, ExportObject, GuestContext, LocalExecutor, Object, TypedEffect,
    component_interface, portable::ServiceRef,
};
use composition_config::{
    CompiledDefinition, Definition, Error, ErrorKind, Result,
};
use composition_core::ActivationOwner;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

/// 只读Schema目录，不包含有效配置值或修改方法。
pub const CATALOG: &str = "configuration.catalog/v1";
/// 受限注册/绑定入口，普通组件不能仅凭类型可见取得它。
pub const CONTROL: &str = "configuration.control/v1";

pub use composition_config::protocol::{
    ConfigurationBinder, ConfigurationBinderClient, ConfigurationReader,
    ConfigurationReaderClient, ConfigurationSnapshot,
};
pub use composition_config::{ConfigBinding, ConfigRef, ConfigSnapshot};
mod binding;
mod slot;
use binding::GrantedBinding;
pub use slot::export_binder_slot;
struct Entry {
    owner: ActivationOwner,
    publication: Option<composition_core::Publication>,
    definition: Definition,
    compiled: CompiledDefinition,
    revision: u64,
    value: Data,
}
#[derive(Default)]
struct Directory {
    entries: RefCell<BTreeMap<String, Rc<Entry>>>,
    next: Cell<u64>,
}

/// 配置声明元数据目录；目录可见不意味着可以读取有效配置。
pub struct ConfigurationCatalog {
    directory: Rc<Directory>,
}
#[component_interface(
    namespace = "configuration",
    name = "catalog",
    version = 1
)]
impl ConfigurationCatalog {
    /// 返回当前已注册的Schema；不读取文件、调用模型或返回实例配置。
    pub fn definitions(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<Vec<Definition>> {
        let own_batch = caller.view().publication();
        Ok(self
            .directory
            .entries
            .borrow()
            .values()
            .filter(|entry| {
                entry.publication.as_ref().is_none_or(|batch| {
                    batch.is_visible()
                        || own_batch
                            .as_ref()
                            .is_some_and(|own| own.same_batch(batch))
                })
            })
            .map(|entry| entry.definition.clone())
            .collect())
    }
}
/// 由可信宿主持有的配置登记与限域Reader签发能力。
pub struct ConfigurationControl {
    directory: Rc<Directory>,
    code: ActivationOwner,
    executor: LocalExecutor,
}
#[component_interface(
    namespace = "configuration",
    name = "control",
    version = 1
)]
impl ConfigurationControl {
    /// 注册前编译Schema、检查说明和实例；失败不发布，成功回执绑定真实注册者。
    pub async fn register(
        &self,
        caller: GuestContext,
        definition: Definition,
        value: Data,
    ) -> composition_compat::Result<TypedEffect<Result<()>>> {
        let prepared =
            tokio::task::spawn_blocking(move || prepare(definition, value))
                .await
                .map_err(|_| {
                    composition_compat::Error::InvalidOperation(
                        "配置声明编译任务失败".into(),
                    )
                })?;
        let (definition, compiled, value) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => return Ok(TypedEffect::read(Err(error))),
        };
        let owner = caller.core_owner();
        let _lease = owner.pin_live().await?;
        let publication = caller.view().publication();
        if let Some(batch) = &publication {
            batch.require_live_owner(owner.identity());
        }
        if self.directory.entries.borrow().contains_key(&definition.id) {
            return Ok(TypedEffect::read(Err(failure(
                ErrorKind::Conflict,
                &definition.id,
                "registration-exists",
            ))));
        }
        let Some(revision) = self.directory.next.get().checked_add(1) else {
            return Ok(TypedEffect::read(Err(failure(
                ErrorKind::RevisionConflict,
                &definition.id,
                "revision-exhausted",
            ))));
        };
        self.directory.next.set(revision);
        let key = definition.id.clone();
        self.directory.entries.borrow_mut().insert(
            key.clone(),
            Rc::new(Entry {
                owner,
                publication,
                definition,
                compiled,
                revision,
                value,
            }),
        );
        let directory = self.directory.clone();
        Ok(TypedEffect::new(
            Ok(()),
            Box::new(move |_| {
                Box::pin(async move {
                    if directory
                        .entries
                        .borrow()
                        .get(&key)
                        .is_some_and(|entry| entry.revision == revision)
                    {
                        directory.entries.borrow_mut().remove(&key);
                    }
                    Ok(())
                })
            }),
        ))
    }

    /// 签发固定一段配置的Binder；此受限入口仅供可信宿主使用。
    /// 不提前绑定临时安装Scope，实际消费者由Binder.activate取得。
    pub async fn binder(
        &self,
        caller: GuestContext,
        definition: String,
    ) -> composition_compat::Result<Result<ServiceRef<ConfigurationBinder>>>
    {
        let entry = self.directory.entries.borrow().get(&definition).cloned();
        let Some(entry) = entry else {
            return Ok(Err(failure(
                ErrorKind::InvalidValue,
                &definition,
                "missing-definition",
            )));
        };
        let _publisher = entry.owner.pin_live().await?;
        let _issuer = caller.core_owner().pin_live().await?;
        let binder = ConfigurationBinder::new(GrantedBinding {
            entry,
            code: self.code.clone(),
            executor: self.executor.clone(),
        });
        let object = Rc::new(binder).export_owned(
            &self.executor,
            self.code.clone(),
            ConfigurationBinder::interface_id(),
        )?;
        Ok(Ok(ServiceRef::new(object.into())?))
    }
}
fn failure(kind: ErrorKind, definition: &str, constraint: &str) -> Error {
    Error {
        kind,
        definition: definition.into(),
        pointer: String::new(),
        constraint: constraint.into(),
    }
}
fn prepare(
    definition: Definition,
    value: Data,
) -> Result<(Definition, CompiledDefinition, Data)> {
    let compiled = definition.compile()?;
    let json = value.clone().into_json().map_err(|_| {
        failure(
            ErrorKind::InvalidValue,
            &definition.id,
            "configuration-data",
        )
    })?;
    compiled.validate(&json)?;
    Ok((definition, compiled, value))
}
#[derive(Component)]
#[component(
    contracts = vec![
        ConfigurationCatalog::contract(),
        ConfigurationControl::contract(),
    ],
    exports = export_services,
)]
struct ConfigurationAssembly {}
fn export_services(
    _instance: Rc<ConfigurationAssembly>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    let directory = Rc::new(Directory::default());
    let catalog = Rc::new(ConfigurationCatalog {
        directory: directory.clone(),
    });
    let control = Rc::new(ConfigurationControl {
        directory,
        code: owner.core_owner(),
        executor: executor.clone(),
    });
    Ok(vec![
        catalog.export(&executor, owner.clone())?,
        control.export(&executor, owner)?,
    ])
}
/// 在当前Application安装一个真实core组件，同时发布公开Schema目录和受限控制面。
pub async fn install(
    application: &Application,
) -> composition_compat::Result<()> {
    application
        .install::<ConfigurationAssembly>(ConfigurationAssemblyInputs {})
        .await?;
    Ok(())
}
