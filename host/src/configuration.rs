//! 配置声明的受管目录与限域读取能力。
//!
//! 公共catalog只返回Schema。control必须由宿主显式授予；Reader只能读取
//! 绑定时冻结的单段配置，不能接受任意namespace查询或借新实例复活旧授权。
use crate::{Application, Component};
use composition_compat::{
    ComponentValue, Data, ExportObject, GuestContext, LocalExecutor, Object, ObjectRef,
    TypedEffect, component_interface,
};
use composition_config::{CompiledDefinition, Definition, Error, ErrorKind, Result};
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

/// 某次绑定的不可变配置，不包含其他配置段或当前环境变量值。
#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "configuration.snapshot", version = 1)]
pub struct ConfigurationSnapshot {
    /// 发布的定义身份。
    pub definition: String,
    /// 包含说明的Schema指纹。
    pub fingerprint: String,
    /// 原注册修订，不随同名替换改变。
    pub revision: u64,
    /// 本段配置的纯数据值。
    pub value: Data,
}
struct Entry {
    owner: ActivationOwner,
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
#[component_interface(namespace = "configuration", name = "catalog", version = 1)]
impl ConfigurationCatalog {
    /// 返回当前已注册的Schema；不读取文件、调用模型或返回实例配置。
    pub fn definitions(&self) -> composition_compat::Result<Vec<Definition>> {
        Ok(self
            .directory
            .entries
            .borrow()
            .values()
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
#[component_interface(namespace = "configuration", name = "control", version = 1)]
impl ConfigurationControl {
    /// 注册前编译Schema、检查说明和实例；失败不发布，成功回执绑定真实注册者。
    pub async fn register(
        &self,
        caller: GuestContext,
        definition: Definition,
        value: Data,
    ) -> composition_compat::Result<TypedEffect<Result<()>>> {
        let prepared = tokio::task::spawn_blocking(move || prepare(definition, value))
            .await
            .map_err(|_| {
                composition_compat::Error::InvalidOperation("配置声明编译任务失败".into())
            })?;
        let (definition, compiled, value) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => return Ok(TypedEffect::read(Err(error))),
        };
        let owner = caller.core_owner();
        let _lease = owner.pin_live().await?;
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

    /// 给实际调用者绑定一段配置；只有持有control的可信装配方可以签发。
    /// Reader的代码属于配置服务，权限有效期同时受签发者与接收者代次限制。
    pub async fn bind(
        &self,
        caller: GuestContext,
        definition: String,
    ) -> composition_compat::Result<Result<ObjectRef<ConfigurationReader>>> {
        let entry = self.directory.entries.borrow().get(&definition).cloned();
        let Some(entry) = entry else {
            return Ok(Err(failure(
                ErrorKind::InvalidValue,
                &definition,
                "missing-definition",
            )));
        };
        let _publisher = entry.owner.pin_live().await?;
        let consumer = caller.core_owner();
        let _consumer = consumer.pin_live().await?;
        let object = Rc::new(ConfigurationReader { entry, consumer }).export_owned(
            &self.executor,
            self.code.clone(),
            ConfigurationReader::interface_id(),
        )?;
        Ok(Ok(ObjectRef::new(object)?))
    }
}
/// 已获授单段配置的读取句柄，不包含名称查询、枚举其他配置或写入方法。
pub struct ConfigurationReader {
    entry: Rc<Entry>,
    consumer: ActivationOwner,
}
#[component_interface(namespace = "configuration", name = "reader", version = 1)]
impl ConfigurationReader {
    /// 返回绑定时的快照；注册者或接收者退役后拒绝旧句柄。
    pub async fn read(&self) -> composition_compat::Result<ConfigurationSnapshot> {
        let _publisher = self.entry.owner.pin_live().await?;
        let _consumer = self.consumer.pin_live().await?;
        Ok(ConfigurationSnapshot {
            definition: self.entry.definition.id.clone(),
            fingerprint: self.entry.compiled.fingerprint().into(),
            revision: self.entry.revision,
            value: self.entry.value.clone(),
        })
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
fn prepare(definition: Definition, value: Data) -> Result<(Definition, CompiledDefinition, Data)> {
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
#[component(contracts=vec![ConfigurationCatalog::contract(), ConfigurationControl::contract()],
    exports=export_services)]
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
pub async fn install(application: &Application) -> composition_compat::Result<()> {
    application
        .install::<ConfigurationAssembly>(ConfigurationAssemblyInputs {})
        .await?;
    Ok(())
}
