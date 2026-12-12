//! 可信宿主组件装配、候选预检和生命周期管理；不向模型暴露管理对象
//!
//! Manager 保存受管根、清单与代码租约；发现身份和激活状态以 core 为准
//! 变更由 operations 串行化，RefCell 借用不能跨 await；UI 组件归 Desktop
#[cfg(test)]
mod adapter_readiness_tests;
mod adapters;
#[cfg(test)]
mod assembly_ownership_tests;
#[cfg(test)]
mod assembly_tests;
mod commands;
#[cfg(test)]
mod configuration_tests;
#[cfg(test)]
mod failure_tests;
mod inventory;
mod languages;
mod loading;
mod migration;
#[cfg(test)]
mod migration_tests;
mod native_assembly;
#[cfg(test)]
mod native_assembly_tests;
#[cfg(test)]
#[path = "../../../compat-native/tests/dynamic/fixture.rs"]
mod native_fixture;
mod official;
mod provider_management;
#[cfg(test)]
mod provider_management_tests;
mod service;
#[cfg(test)]
#[path = "../../../test-support/language.rs"]
mod test_language;
#[cfg(test)]
mod tests;
mod transaction;
mod trust;
#[cfg(test)]
mod trust_tests;
#[cfg(test)]
use composition_compat::Contract;
use composition_compat::{GuestContext, Object, Value as Wire};
use loading::Prepared;
use magumu::configuration;
use magumu::configuration::{
    ComponentBackend, ComponentConfig, ComponentTarget, Config,
    resolve_component_versions,
};
use magumu_run_controller::*;
use magumu_session_api::Client;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
};
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("组件装配：{error}"))
}
struct Record {
    prepared: Prepared,
    id: composition_core::FiberId,
    registration: Option<Registration>,
    origin: Option<PathBuf>,
}
/// 同一 Application 的组件管理入口；注册、信任和原生代码租约归此实例
pub struct Manager {
    graph_authority: composition_host::graph::GraphAuthority,
    trust: RefCell<trust::TrustStore>,
    credential_protector: RefCell<Option<CredentialProtector>>,
    client: RefCell<Option<Client>>,
    providers: RefCell<BTreeMap<String, ProviderConfig>>,
    provider_inventory: RefCell<BTreeMap<String, inventory::Provider>>,
    settings: RefCell<BTreeMap<String, serde_json::Value>>,
    application: Application,
    tools: Tools,
    records: RefCell<BTreeMap<String, Record>>,
    retained: RefCell<Vec<(String, composition_native::WeakNativeLibrary)>>,
    ui: RefCell<Option<GuestContext>>,
    operations: tokio::sync::Mutex<()>,
}
/// Provider装配前同步登记凭据的回调；失败必须阻止传输初始化
pub(crate) type CredentialProtector = Rc<dyn Fn(&ProviderConfig) -> Result<()>>;
impl Manager {
    /// 查询管理记录是否存在，不代表内核当前处于 Active
    pub fn is_loaded(&self, name: &str) -> bool {
        self.records.borrow().contains_key(name)
    }
    /// 将管理服务装配进 application 并返回共享管理器；装配错误返回 Protocol
    /// 不自动加载清单，服务与受管根最终由 Application 关闭回收
    pub async fn install(
        application: Application,
        tools: Tools,
    ) -> Result<Rc<Self>> {
        if application
            .provider(composition_host::configuration::CONTROL)
            .await
            .map_err(bridge)?
            .is_none()
        {
            composition_host::configuration::install(&application)
                .await
                .map_err(bridge)?;
        }
        let manager = Rc::new(Self {
            graph_authority: composition_host::graph::GraphAuthority::new(
                application.clone(),
            ),
            trust: Default::default(),
            credential_protector: RefCell::new(None),
            client: RefCell::new(None),
            providers: Default::default(),
            provider_inventory: Default::default(),
            settings: Default::default(),
            application: application.clone(),
            tools,
            records: RefCell::new(BTreeMap::new()),
            retained: RefCell::new(vec![]),
            ui: RefCell::new(None),
            operations: tokio::sync::Mutex::new(()),
        });
        application
            .install::<service::ManagerService>(service::ManagerServiceInputs {
                manager: manager.clone(),
            })
            .await
            .map_err(bridge)?;
        Ok(manager)
    }
    /// 冻结启动实例设置；只提取 settings，不保存全局配置。
    pub fn set_configuration(
        &self,
        document: &serde_json::Value,
    ) -> Result<()> {
        let mut settings = BTreeMap::new();
        for component in document
            .get("components")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            let (config, value) =
                configuration::discovery::component_envelope(component)?;
            if let Some(value) = value {
                settings.insert(config.name, value);
            }
        }
        *self.settings.borrow_mut() = settings;
        Ok(())
    }
    /// 记录已挂载 Desktop 的所有者；后续 UI 清单在该生命周期下装配
    pub fn set_ui(&self, context: GuestContext) {
        *self.ui.borrow_mut() = Some(context);
    }
    /// 绑定稳定协调器及已配置 Provider，用于动态注册和候选兼容性预检
    pub fn set_client(&self, client: Client, providers: &[ProviderConfig]) {
        *self.client.borrow_mut() = Some(client);
        for provider in providers {
            self.record_provider(provider, "启动配置".into());
        }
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
            return Err(Error::Configuration(
                "Provider已存在；请使用/provider reload 名称重新判定环境"
                    .into(),
            ));
        }
        // 工厂激活前拒绝覆盖已有动态模型，避免已发布候选与目录刷新自碰撞。
        for model in &provider.models {
            let interface = magumu_run_controller::components::model::interface(
                &provider.model_id(model),
            );
            if self
                .application
                .provider(&interface)
                .await
                .map_err(bridge)?
                .is_some()
            {
                return Err(Error::Configuration("模型身份已存在".into()));
            }
        }
        if let Some(protect) = self.credential_protector.borrow().clone() {
            protect(&provider)?;
        } else if provider.api_key_env.is_some() {
            return Err(Error::Configuration(
                "宿主未安装凭据脱敏登记器".into(),
            ));
        }
        magumu_run_controller::components::providers::install(
            &self.application,
            std::slice::from_ref(&provider),
        )
        .await?;
        if let Err(error) = client
            .command(Command::RegisterProvider(Box::new(
                provider.clone().into(),
            )))
            .await
        {
            for model in &provider.models {
                if let Some(binding) = self
                    .application
                    .provider(
                        &magumu_run_controller::components::model::interface(
                            &provider.model_id(model),
                        ),
                    )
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
        self.record_provider(&provider, path.display().to_string());
        Ok(self.provider_notice(&provider.name))
    }
    /// 按加载依赖排序并依次装配；循环依赖返回 Configuration
    /// 任一项失败立即停止，已提交的前序组件保留，不承诺整批回滚
    pub async fn install_many(
        &self,
        manifests: Vec<ComponentConfig>,
    ) -> Result<()> {
        let mut pending = manifests;
        while !pending.is_empty() {
            let interfaces = pending
                .iter()
                .flat_map(ComponentConfig::interfaces)
                .collect::<std::collections::BTreeSet<_>>();
            let position = pending
                .iter()
                .position(|manifest| {
                    manifest
                        .required_load_dependencies()
                        .iter()
                        .all(|required| !interfaces.contains(required))
                })
                .ok_or_else(|| {
                    Error::Configuration("组件清单存在循环依赖".into())
                })?;
            let config = pending.remove(position);
            self.load(config, None).await?;
        }
        Ok(())
    }
    /// 先装配 Backend/Adapter 及其递归加载依赖；不提前加载无关业务组件
    /// 错误和已提交前序项的保留规则与 install_many 一致
    pub async fn install_prerequisites(
        &self,
        manifests: &[ComponentConfig],
    ) -> Result<()> {
        let mut needed = manifests
            .iter()
            .filter(|module| {
                matches!(
                    module.target,
                    ComponentTarget::Adapter { .. }
                        | ComponentTarget::Backend { .. }
                )
            })
            .map(ComponentConfig::interface)
            .collect::<std::collections::BTreeSet<_>>();
        loop {
            let before = needed.len();
            for module in manifests {
                if module.interfaces().iter().any(|name| needed.contains(name))
                {
                    needed.extend(module.required_load_dependencies());
                }
            }
            if needed.len() == before {
                break;
            }
        }
        self.install_many(
            manifests
                .iter()
                .filter(|module| {
                    module.interfaces().iter().any(|name| needed.contains(name))
                })
                .cloned()
                .collect(),
        )
        .await
    }
    /// 设置 provider-load 装配前的凭据脱敏登记器；回调失败阻止后续装配
    pub fn protect_credentials_with(&self, protect: CredentialProtector) {
        *self.credential_protector.borrow_mut() = Some(protect);
    }
    /// 规范化并读取有界清单，再准备、预检和提交候选，返回完成提示
    /// 配置/依赖/信任失败保留旧发现；提交后的失败以 PartialEffects 表达
    pub async fn load_file(&self, path: &Path) -> Result<String> {
        let path = tokio::fs::canonicalize(path).await?;
        let source = loading::read_text(&path, 2 * 1024 * 1024).await?;
        let mut document = Config::parse_document(&source)?;
        languages::resolve_reference(&self.application, &mut document).await?;
        let (mut manifest, settings) =
            configuration::discovery::component_envelope(&document)?;
        manifest.resolve(path.parent().unwrap_or(Path::new(".")));
        self.load_configured(manifest, Some(path), settings).await
    }
    /// 按管理名称重载；有来源路径时重读清单，否则重用启动配置
    /// 未知名称返回 Unknown，其他错误及提交语义与 load_file 相同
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
    async fn load(
        &self,
        config: ComponentConfig,
        origin: Option<PathBuf>,
    ) -> Result<String> {
        let settings = self.settings.borrow().get(&config.name).cloned();
        self.load_configured(config, origin, settings).await
    }
    async fn load_configured(
        &self,
        config: ComponentConfig,
        origin: Option<PathBuf>,
        settings: Option<serde_json::Value>,
    ) -> Result<String> {
        self.load_candidate(config, origin, settings, None).await
    }
    async fn load_candidate(
        &self,
        config: ComponentConfig,
        origin: Option<PathBuf>,
        settings: Option<serde_json::Value>,
        opened: Option<official::Opened>,
    ) -> Result<String> {
        // 锁跨候选准备到提交；所有 RefCell 内容先复制，避免借用跨服务 await
        let _operation = self.operations.lock().await;
        let started = std::time::Instant::now();
        let grant = self
            .trust
            .borrow_mut()
            .grant(origin.as_deref(), &config.name)?;
        official::validate(&config, grant.is_some())?;
        if let ComponentTarget::Model { alias } = &config.target
            && grant.is_none()
            && self.providers.borrow().values().any(|provider| {
                provider
                    .models
                    .iter()
                    .any(|model| provider.model_id(model) == *alias)
            })
        {
            return Err(Error::Configuration(
                "Provider模型只能通过Adapter替换，不允许绕过Provider策略"
                    .into(),
            ));
        }
        let name = config.name.clone();
        if self.records.borrow().get(&name).is_some_and(|record| {
            record.prepared.config.interfaces() != config.interfaces()
                || record.prepared.config.is_ui() != config.is_ui()
        }) {
            return Err(Error::Configuration(
                "同名组件替换不能改变接口身份或所有权范围；请先显式卸载".into(),
            ));
        }
        if self.records.borrow().iter().any(|(key, record)| {
            key != &name
                && record
                    .prepared
                    .config
                    .interfaces()
                    .iter()
                    .any(|provided| config.interfaces().contains(provided))
        }) {
            return Err(Error::Configuration(
                "接口已由另一个受管模块提供".into(),
            ));
        }
        let parent = if config.is_ui() {
            Some(self.ui.borrow().clone().ok_or_else(|| {
                Error::Configuration("无界面模式不加载UI组件".into())
            })?)
        } else {
            None
        };
        let publication = transaction::CandidatePublication::prepare(
            &self.application,
            &config,
            parent.as_ref(),
        )
        .await?;
        let mut migrations = migration::Migration::discover(
            &self.application,
            &config.interfaces(),
        )
        .await
        .map_err(bridge)?;
        if !migrations.is_empty() && grant.is_none() {
            return Err(Error::Configuration(
                "authority状态迁移需要显式full_product批准".into(),
            ));
        }
        let backend_id = configuration::discovery::backend_id(
            config.backend.as_str(),
            config.backend_version,
        );
        let backend = self
            .records
            .borrow()
            .values()
            .filter_map(|record| record.prepared.backend_options.as_ref())
            .find(|definition| definition.id == backend_id)
            .cloned();
        configuration::discovery::check_backend_options(
            &config,
            backend.as_ref(),
        )?;
        let candidate =
            configuration::discovery::discover(&config, settings.as_ref())?;
        tracing::debug!(
            event = "manager_startup_stage",
            module = config.name,
            stage = "discovery",
            elapsed_ms = started.elapsed().as_millis() as u64,
        );
        let backend_options = candidate
            .as_ref()
            .and_then(|candidate| candidate.backend_options.clone());
        let discovered_code = candidate
            .as_ref()
            .map(|candidate| candidate.source_sha256.clone());
        let official_code = official::expected_code(&config)?;
        if let (Some(declared), Some(released)) =
            (&discovered_code, &official_code)
            && declared != released
        {
            return Err(Error::Configuration(
                "官方模块发布摘要与配置声明摘要冲突".into(),
            ));
        }
        let expected_code = official_code.or(discovered_code);
        let adapter_schemas = candidate
            .as_ref()
            .and_then(|candidate| candidate.adapter.clone());
        let configured = if let Some(candidate) = candidate {
            Some(
                configuration::grant(
                    &self.application,
                    candidate,
                    publication.view(),
                )
                .await?,
            )
        } else {
            None
        };
        let mut capabilities: Vec<_> = migrations
            .iter()
            .map(migration::Migration::capability)
            .collect();
        if let Some((_, binder)) = &configured {
            capabilities.push(("configuration".into(), binder.clone()));
        }
        let mut prepared = loading::prepare(
            &self.application,
            &self.graph_authority,
            config,
            grant.clone(),
            capabilities,
            &migrations,
            loading::CodeSource {
                expected: expected_code.as_deref(),
                opened,
            },
        )
        .await?;
        prepared._configuration_scope = configured.map(|(scope, _)| scope);
        tracing::debug!(
            event = "manager_startup_stage",
            module = prepared.config.name,
            stage = "prepared",
            elapsed_ms = started.elapsed().as_millis() as u64,
        );
        prepared.backend_options = backend_options;
        prepared.adapter_schemas = adapter_schemas;
        let providers = self
            .providers
            .borrow()
            .values()
            .cloned()
            .collect::<Vec<_>>();
        adapters::preflight(&self.application, &prepared, &providers).await?;
        let instances = self
            .records
            .borrow()
            .values()
            .map(|record| record.prepared.config.clone())
            .collect::<Vec<_>>();
        languages::preflight(&self.application, &prepared, &instances).await?;
        for required in prepared.config.required_load_dependencies() {
            if self
                .application
                .provider(&required)
                .await
                .map_err(bridge)?
                .is_none()
            {
                return Err(Error::ToolUnavailable(format!(
                    "组件依赖未就绪：{required}"
                )));
            }
        }
        if let Some(grant) = &grant {
            grant.check().map_err(bridge)?;
        }
        let dependents = adapters::capture_dependents(
            &self.application,
            &prepared.config.target,
            &providers,
        )
        .await?;
        let adapter_interface = match &prepared.config.target {
            ComponentTarget::Adapter { .. } => {
                Some(prepared.config.interface())
            }
            _ => None,
        };
        // 迁移已冻结旧权威；提交失败必须逐一 abort，恢复失败不能伪报无副作用
        let committed = self
            .commit_prepared(
                &prepared,
                parent.as_ref(),
                grant.as_ref(),
                &mut migrations,
                publication,
            )
            .await;
        let committed = match committed {
            Ok(committed) => committed,
            Err(error) => {
                for migration in &mut migrations {
                    if let Err(recovery) = migration.abort().await {
                        return Err(Error::PartialEffects(format!(
                            "候选未提交：{error}；旧权威resume失败：{recovery}"
                        )));
                    }
                }
                return Err(error);
            }
        };
        let id = committed.id;
        let registration = self.register(&prepared.config).await;
        let registration_error = registration.as_ref().err().cloned();
        let registration = registration.unwrap_or(None);
        if let Some(settings) = settings {
            self.settings.borrow_mut().insert(name.clone(), settings);
        } else {
            self.settings.borrow_mut().remove(&name);
        }
        let previous = self.records.borrow_mut().remove(&name);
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
        // 已提交记录先保留；模型重建失败沿用提交后的部分成功错误路径。
        let readiness = async {
            if let Some(interface) = adapter_interface
                && !dependents.is_empty()
            {
                let key = self
                    .application
                    .interfaces()
                    .service_key(&interface)
                    .map_err(bridge)?;
                adapters::wait_dependents(
                    &self.application,
                    key,
                    id,
                    &dependents,
                )
                .await?;
            }
            Ok::<(), Error>(())
        }
        .await;
        let errors = [
            committed.authority_error,
            registration_error,
            readiness.err(),
        ]
        .into_iter()
        .flatten()
        .map(|error| error.to_string())
        .collect::<Vec<_>>();
        if !errors.is_empty() {
            return Err(Error::PartialEffects(format!(
                "组件 {name} 发现已提交：{}",
                errors.join("；"),
            )));
        }
        tracing::info!(
            event = "component_loaded",
            component = ?id,
            "受管模块已加载"
        );
        Ok(format!("组件 {name} 已加载"))
    }
    async fn register(
        &self,
        config: &ComponentConfig,
    ) -> Result<Option<Registration>> {
        if let ComponentTarget::Model { alias } = &config.target {
            magumu_run_controller::components::model_directory::declare(
                &self.application,
                alias,
            )
            .await?;
        }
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
    /// 撤去工具注册并退役受管根；在途原生对象仍持代码租约
    /// 未知名称返回 Unknown；退役失败放回管理记录并返回原错误
    pub async fn unload(&self, name: &str) -> Result<String> {
        let _operation = self.operations.lock().await;
        let mut record = self
            .records
            .borrow_mut()
            .remove(name)
            .ok_or_else(|| Error::Unknown(format!("组件：{name}")))?;
        record.registration.take();
        if let Err(error) =
            self.application.retire(record.id).await.map_err(bridge)
        {
            self.records.borrow_mut().insert(name.into(), record);
            return Err(error);
        }
        let directory = if let ComponentTarget::Model { alias } =
            &record.prepared.config.target
        {
            magumu_run_controller::components::model_directory::remove(
                &self.application,
                alias,
            )
            .await
        } else {
            Ok(())
        };
        self.retain_code(record);
        directory?;
        Ok(format!(
            "组件 {name} 已退役；在途旧句柄释放前保留旧版本实例"
        ))
    }
    fn retain_code(&self, record: Record) {
        if let Some(library) = record.prepared.library
            && library.live_instances() != 0
        {
            self.retained
                .borrow_mut()
                .push((record.prepared.config.name, library.downgrade()));
        }
        self.retained.borrow_mut().retain(|(_, library)| {
            library
                .upgrade()
                .is_some_and(|code| code.live_instances() != 0)
        });
    }
    /// 以实际内核快照返回受管项和存活代码租约；不解析不透明 FiberId
    /// 状态查询失败返回 Protocol，已从内核移出的项显示 Removed/无 epoch
    pub async fn list(&self) -> Result<inventory::Inventory> {
        let status = self.application.status().await.map_err(bridge)?;
        // 宿主Drop只入队Release/Destroy；观察实例数前排空既有消息，
        // 不把core已释放句柄误报为仍有执行实例，也不提前宣称执行已回收。
        let mut libraries = self
            .records
            .borrow()
            .values()
            .filter_map(|record| record.prepared.library.clone())
            .collect::<Vec<_>>();
        libraries.extend(
            self.retained
                .borrow()
                .iter()
                .filter_map(|(_, code)| code.upgrade()),
        );
        for library in libraries {
            library.drain().await.map_err(bridge)?;
        }
        self.retained.borrow_mut().retain(|(_, library)| {
            library
                .upgrade()
                .is_some_and(|code| code.live_instances() != 0)
        });
        let modules = self
            .records
            .borrow()
            .iter()
            .map(|(name, record)| {
                let fiber = status.get(record.id);
                let native_instances = record
                    .prepared
                    .library
                    .as_ref()
                    .map_or(0, |library| library.live_instances());
                inventory::Module {
                    name: name.clone(),
                    interface: record.prepared.config.interface(),
                    id: format!("{:?}", record.id),
                    state: fiber
                        .map_or(inventory::ModuleState::Removed, |fiber| {
                            inventory::ModuleState::from(fiber.state)
                        }),
                    epoch: fiber.map(|fiber| fiber.epoch),
                    native_instances,
                }
            })
            .collect::<Vec<_>>();
        let retained = self
            .retained
            .borrow()
            .iter()
            .filter_map(|(name, library)| {
                Some(inventory::RetainedCode {
                    name: name.clone(),
                    native_instances: library.upgrade()?.live_instances(),
                })
            })
            .collect::<Vec<_>>();
        Ok(inventory::Inventory {
            providers: self
                .provider_inventory
                .borrow()
                .values()
                .cloned()
                .collect(),
            modules,
            retained_code: retained,
        })
    }
}
