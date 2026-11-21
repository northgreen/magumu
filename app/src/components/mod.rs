//! 可信宿主组件装配。模型与脚本不能获得此管理对象
mod adapters;
mod commands;
#[cfg(test)]
mod failure_tests;
mod languages;
mod loading;
#[cfg(test)]
#[path = "../../../test-support/language.rs"]
mod test_language;
#[cfg(test)]
mod tests;
use composition_compat::{
    Contract, Effect, GuestContext, InterfaceId, Method, Object, Shape, Value as Wire,
};
use loading::Prepared;
use next_agent::*;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
};
pub const INTERFACE: &str = "app.components/v1";
fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "app".into(),
            name: "components".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: ["load", "reload", "unload", "list", "provider-load"]
            .into_iter()
            .map(|name| {
                (
                    name.into(),
                    Method {
                        arguments: vec![Shape::String],
                        output: Shape::String,
                    },
                )
            })
            .collect(),
    }
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("组件装配：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
struct Record {
    prepared: Prepared,
    id: composition_core::FiberId,
    registration: Option<Registration>,
    origin: Option<PathBuf>,
}
pub struct Manager {
    credential_protector: RefCell<Option<CredentialProtector>>,
    client: RefCell<Option<Client>>,
    providers: RefCell<BTreeMap<String, ProviderConfig>>,
    application: Application,
    tools: Tools,
    records: RefCell<BTreeMap<String, Record>>,
    retained: RefCell<Vec<(String, composition_native::NativeLibrary)>>,
    ui: RefCell<Option<GuestContext>>,
    operations: tokio::sync::Mutex<()>,
}
pub(crate) type CredentialProtector = Rc<dyn Fn(&ProviderConfig) -> Result<()>>;
impl Manager {
    pub fn is_loaded(&self, name: &str) -> bool {
        self.records.borrow().contains_key(name)
    }
    pub async fn install(application: Application, tools: Tools) -> Result<Rc<Self>> {
        let manager = Rc::new(Self {
            credential_protector: RefCell::new(None),
            client: RefCell::new(None),
            providers: Default::default(),
            application: application.clone(),
            tools,
            records: RefCell::new(BTreeMap::new()),
            retained: RefCell::new(vec![]),
            ui: RefCell::new(None),
            operations: tokio::sync::Mutex::new(()),
        });
        let service = manager.clone();
        application
            .provide(contract(), move |owner, executor| {
                let service = service.clone();
                Box::pin(async move {
                    Object::export(&executor, owner, contract(), move |_, method, mut args| {
                        let service = service.clone();
                        Box::pin(async move {
                            let Wire::String(input) = args.remove(0) else {
                                unreachable!()
                            };
                            let result = match method.as_str() {
                                "load" => service.load_file(Path::new(&input)).await,
                                "provider-load" => service.load_provider(Path::new(&input)).await,
                                "reload" => service.reload(&input).await,
                                "unload" => service.unload(&input).await,
                                "list" => service.list().await,
                                _ => Err(Error::InvalidArguments("未知组件管理方法".into())),
                            };
                            Ok(Effect::read(Wire::String(
                                serde_json::to_string(&result).map_err(foreign)?,
                            )))
                        })
                    })
                })
            })
            .await
            .map_err(bridge)?;
        Ok(manager)
    }
    pub fn set_ui(&self, context: GuestContext) {
        *self.ui.borrow_mut() = Some(context);
    }
    pub fn set_client(&self, client: Client, providers: &[ProviderConfig]) {
        *self.client.borrow_mut() = Some(client);
        self.providers.borrow_mut().extend(
            providers
                .iter()
                .map(|provider| (provider.name.clone(), provider.clone())),
        );
    }
    async fn load_provider(&self, path: &Path) -> Result<String> {
        let _operation = self.operations.lock().await;
        let client = self
            .client
            .borrow()
            .clone()
            .ok_or_else(|| Error::Configuration("协调器未就绪".into()))?;
        let input = loading::read_text(path, 2 * 1024 * 1024).await?;
        let provider: ProviderConfig = serde_json::from_str(&input)?;
        provider.validate()?;
        if self.providers.borrow().contains_key(&provider.name) {
            return Err(Error::Configuration("Provider已存在".into()));
        }
        if let Some(protect) = self.credential_protector.borrow().clone() {
            protect(&provider)?;
        } else if provider.api_key_env.is_some() {
            return Err(Error::Configuration("宿主未安装凭据脱敏登记器".into()));
        }
        next_agent::components::providers::install(
            &self.application,
            std::slice::from_ref(&provider),
        )
        .await?;
        if let Err(error) = client
            .command(Command::RegisterProvider(Box::new(provider.clone())))
            .await
        {
            for model in &provider.models {
                if let Some(binding) = self
                    .application
                    .provider(&next_agent::components::model::interface(
                        &provider.model_id(model),
                    ))
                    .await
                    .map_err(bridge)?
                {
                    self.application
                        .retire(binding.fiber)
                        .await
                        .map_err(bridge)?;
                }
            }
            return Err(error);
        }
        self.providers
            .borrow_mut()
            .insert(provider.name.clone(), provider.clone());
        Ok(format!("Provider {} 已加载", provider.name))
    }
    pub async fn install_many(&self, manifests: Vec<ComponentConfig>) -> Result<()> {
        let mut pending = manifests;
        while !pending.is_empty() {
            let interfaces = pending
                .iter()
                .map(ComponentConfig::interface)
                .collect::<std::collections::BTreeSet<_>>();
            let position = pending
                .iter()
                .position(|manifest| {
                    manifest
                        .load_dependencies()
                        .iter()
                        .all(|required| !interfaces.contains(required))
                })
                .ok_or_else(|| Error::Configuration("组件清单存在循环依赖".into()))?;
            let config = pending.remove(position);
            self.load(config, None).await?;
        }
        Ok(())
    }
    pub async fn install_prerequisites(&self, manifests: &[ComponentConfig]) -> Result<()> {
        let mut needed = manifests
            .iter()
            .filter(|module| {
                matches!(
                    module.target,
                    ComponentTarget::Adapter { .. } | ComponentTarget::Backend { .. }
                )
            })
            .map(ComponentConfig::interface)
            .collect::<std::collections::BTreeSet<_>>();
        loop {
            let before = needed.len();
            for module in manifests {
                if needed.contains(&module.interface()) {
                    needed.extend(module.load_dependencies());
                }
            }
            if needed.len() == before {
                break;
            }
        }
        self.install_many(
            manifests
                .iter()
                .filter(|module| needed.contains(&module.interface()))
                .cloned()
                .collect(),
        )
        .await
    }
    pub fn protect_credentials_with(&self, protect: CredentialProtector) {
        *self.credential_protector.borrow_mut() = Some(protect);
    }
    pub async fn load_file(&self, path: &Path) -> Result<String> {
        let source = loading::read_text(path, 2 * 1024 * 1024).await?;
        let manifest = ComponentConfig::parse(&source, path.parent().unwrap_or(Path::new(".")))?;
        self.load(manifest, Some(path.into())).await
    }
    pub async fn reload(&self, name: &str) -> Result<String> {
        let (config, origin) = {
            let records = self.records.borrow();
            let record = records
                .get(name)
                .ok_or_else(|| Error::Unknown(format!("组件：{name}")))?;
            (record.prepared.config.clone(), record.origin.clone())
        };
        if let Some(path) = origin {
            self.load_file(&path).await
        } else {
            self.load(config, None).await
        }
    }
    async fn load(&self, config: ComponentConfig, origin: Option<PathBuf>) -> Result<String> {
        let _operation = self.operations.lock().await;
        if let ComponentTarget::Model { alias } = &config.target
            && self.providers.borrow().values().any(|provider| {
                provider
                    .models
                    .iter()
                    .any(|model| provider.model_id(model) == *alias)
            })
        {
            return Err(Error::Configuration(
                "Provider模型只能通过Adapter替换，不允许绕过Provider策略".into(),
            ));
        }
        let name = config.name.clone();
        let interface = config.interface();
        if self.records.borrow().get(&name).is_some_and(|record| {
            record.prepared.config.interface() != interface
                || record.prepared.config.is_ui() != config.is_ui()
        }) {
            return Err(Error::Configuration(
                "同名组件替换不能改变接口身份或所有权范围；请先显式卸载".into(),
            ));
        }
        if self
            .records
            .borrow()
            .iter()
            .any(|(key, record)| key != &name && record.prepared.config.interface() == interface)
        {
            return Err(Error::Configuration("接口已由另一个受管模块提供".into()));
        }
        let parent = if config.is_ui() {
            Some(
                self.ui
                    .borrow()
                    .clone()
                    .ok_or_else(|| Error::Configuration("无界面模式不加载UI组件".into()))?,
            )
        } else {
            None
        };
        let prepared = loading::prepare(&self.application, config).await?;
        let providers = self
            .providers
            .borrow()
            .values()
            .cloned()
            .collect::<Vec<_>>();
        adapters::preflight(&self.application, &prepared, &providers).await?;
        languages::preflight(&self.application, &prepared).await?;
        for required in &prepared.config.requires {
            if self
                .application
                .provider(required)
                .await
                .map_err(bridge)?
                .is_none()
            {
                return Err(Error::ToolUnavailable(format!(
                    "组件依赖未就绪：{required}"
                )));
            }
        }
        let mut previous = self.records.borrow_mut().remove(&name);
        if let Some(record) = previous.as_mut() {
            record.registration.take();
            if let Err(error) = self.application.retire(record.id).await.map_err(bridge) {
                self.records
                    .borrow_mut()
                    .insert(name, previous.expect("旧模块存在"));
                return Err(error);
            }
        }
        let key = self
            .application
            .interfaces()
            .service_key(&interface)
            .map_err(bridge)?;
        let existing = self
            .application
            .status()
            .await
            .map_err(bridge)?
            .fibers
            .iter()
            .filter(|fiber| !fiber.retired && fiber.provided.contains(&key))
            .map(|fiber| fiber.id)
            .collect::<Vec<_>>();
        for id in existing {
            self.application.retire(id).await.map_err(bridge)?;
        }
        let result = self.mount(&prepared, parent.as_ref()).await;
        let id = match result {
            Ok(id) => id,
            Err(error) => {
                if let Some(old) = previous {
                    match self.mount(&old.prepared, parent.as_ref()).await {
                        Ok(id) => {
                            let registration = self.register(&old.prepared.config).await?;
                            self.records.borrow_mut().insert(
                                name.clone(),
                                Record {
                                    prepared: old.prepared,
                                    id,
                                    registration,
                                    origin: old.origin,
                                },
                            );
                        }
                        Err(rollback) => {
                            self.retain_code(old);
                            return Err(Error::Protocol(format!(
                                "替换失败：{error}；恢复旧实现失败：{rollback}"
                            )));
                        }
                    }
                }
                return Err(error);
            }
        };
        let registration = match self.register(&prepared.config).await {
            Ok(registration) => registration,
            Err(error) => {
                self.application.retire(id).await.map_err(bridge)?;
                return Err(error);
            }
        };
        if let Some(previous) = previous {
            self.retain_code(previous);
        }
        self.records.borrow_mut().insert(
            name.clone(),
            Record {
                prepared,
                id,
                registration,
                origin,
            },
        );
        tracing::info!(event="component_loaded",component=?id,"受管模块已加载");
        Ok(format!("组件 {name} 已加载"))
    }
    async fn mount(
        &self,
        prepared: &Prepared,
        parent: Option<&GuestContext>,
    ) -> Result<composition_core::FiberId> {
        let id = if let Some(parent) = parent {
            self.application
                .mount_in(parent, prepared.component.clone())
                .await
                .map_err(bridge)?
        } else {
            self.application
                .mount(
                    prepared.component.clone(),
                    composition_core::View::default(),
                )
                .await
                .map_err(bridge)?
        };
        let result = async {
            let interface = prepared.config.interface();
            let scope = self
                .application
                .scope("app.component.verify", vec![interface.clone()])
                .await
                .map_err(bridge)?;
            let result = scope.require(&interface).await.map(|_| ()).map_err(bridge);
            let cleanup = scope.close().await.map_err(bridge);
            result.and(cleanup)?;
            if let ComponentTarget::Adapter { api_type, version } = &prepared.config.target {
                let providers = self
                    .providers
                    .borrow()
                    .values()
                    .filter(|provider| {
                        provider.adapter == *api_type && provider.adapter_version == *version
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                for provider in providers {
                    for model in &provider.models {
                        let name =
                            next_agent::components::model::interface(&provider.model_id(model));
                        let scope = self
                            .application
                            .scope("app.adapter.verify-model", vec![name.clone()])
                            .await
                            .map_err(bridge)?;
                        let result = scope.require(&name).await.map(|_| ()).map_err(bridge);
                        let cleanup = scope.close().await.map_err(bridge);
                        result.and(cleanup)?;
                    }
                }
            }
            Ok::<_, Error>(())
        }
        .await;
        if let Err(error) = result {
            self.application.retire(id).await.map_err(bridge)?;
            return Err(error);
        }
        Ok(id)
    }
    async fn register(&self, config: &ComponentConfig) -> Result<Option<Registration>> {
        if let ComponentTarget::Tool { spec } = &config.target {
            let registration = self
                .tools
                .register_service(spec.clone(), &config.interface())?;
            self.tools.ready().await?;
            Ok(Some(registration))
        } else {
            Ok(None)
        }
    }
    pub async fn unload(&self, name: &str) -> Result<String> {
        let _operation = self.operations.lock().await;
        let mut record = self
            .records
            .borrow_mut()
            .remove(name)
            .ok_or_else(|| Error::Unknown(format!("组件：{name}")))?;
        record.registration.take();
        if let Err(error) = self.application.retire(record.id).await.map_err(bridge) {
            self.records.borrow_mut().insert(name.into(), record);
            return Err(error);
        }
        self.retain_code(record);
        Ok(format!("组件 {name} 已退役；在途旧句柄释放前保留代码租约"))
    }
    fn retain_code(&self, record: Record) {
        if let Some(library) = record.prepared.library
            && library.live_instances() != 0
        {
            self.retained
                .borrow_mut()
                .push((record.prepared.config.name, library));
        }
        self.retained
            .borrow_mut()
            .retain(|(_, library)| library.live_instances() != 0);
    }
    pub async fn list(&self) -> Result<String> {
        let status = self.application.status().await.map_err(bridge)?;
        self.retained
            .borrow_mut()
            .retain(|(_, library)| library.live_instances() != 0);
        let modules = self
            .records
            .borrow()
            .iter()
            .map(|(name, record)| {
                let fiber = status.get(record.id);
                let state = fiber
                    .map(|fiber| format!("{:?}", fiber.state))
                    .unwrap_or_else(|| "Removed".into());
                let native_instances = record
                    .prepared
                    .library
                    .as_ref()
                    .map_or(0, |library| library.live_instances());
                serde_json::json!({
                    "name": name,
                    "interface": record.prepared.config.interface(),
                    "id": format!("{:?}", record.id),
                    "state": state,
                    "epoch": fiber.map(|fiber| fiber.epoch),
                    "native_instances": native_instances
                })
            })
            .collect::<Vec<_>>();
        let retained = self
            .retained
            .borrow()
            .iter()
            .map(|(name, library)| {
                serde_json::json!({
                    "name": name,
                    "native_instances": library.live_instances()
                })
            })
            .collect::<Vec<_>>();
        serde_json::to_string_pretty(
            &serde_json::json!({"modules":modules,"retained_code":retained}),
        )
        .map_err(Error::from)
    }
}
