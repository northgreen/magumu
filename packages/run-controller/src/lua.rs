//! Lua业务登记投影；解释器准备与执行由受管工具提供者拥有。
use crate::tools::provider::{self, ProviderTool};
use crate::*;
use magumu_tools_provider::hosting::Binding;

/// Actor持有登记权，提供者持有编译结果与独立调用生命周期。
pub struct LuaTools {
    application: Application,
    owns_host: bool,
}
impl LuaTools {
    /// 创建拥有独立 Application 的登记入口，调用方负责通过 close 排空。
    pub fn new() -> Result<Self> {
        Ok(Self {
            application: Application::new(),
            owns_host: true,
        })
    }
    /// 复用宿主 Application 登记工具，应用关闭权继续归宿主所有。
    pub fn in_application(application: Application) -> Result<Self> {
        Ok(Self {
            application,
            owns_host: false,
        })
    }
    /// 校验声明和源码限额，经受管工厂准备后登记并返回注册回执。
    /// 准备绑定须与提交声明匹配，执行继续沿工具目录的授权和代次检查。
    pub async fn register(
        &self,
        tools: &Tools,
        spec: ToolSpec,
        source: String,
    ) -> Result<Registration> {
        let prepared = Self::prepare(&self.application, &spec, source).await?;
        self.register_prepared(tools, spec, prepared)
    }
    pub(crate) async fn prepare(
        application: &Application,
        spec: &ToolSpec,
        source: String,
    ) -> Result<Binding> {
        crate::tools::validate_spec(spec)?;
        if source.len() > magumu_tools_provider::lua::MAX_LUA_SOURCE_BYTES {
            return Err(Error::Configuration(
                "Lua tool source exceeds 128KiB".into(),
            ));
        }
        let (scope, factory) = provider::factory(application).await?;
        let result = factory
            .prepare_lua(spec.clone(), source)
            .await
            .map_err(provider::bridge)
            .and_then(|result| result.map_err(Error::from));
        let closed = scope.close().await.map_err(provider::bridge);
        result.and_then(|value| closed.map(|_| value))
    }
    pub(crate) fn register_prepared(
        &self,
        tools: &Tools,
        spec: ToolSpec,
        prepared: Binding,
    ) -> Result<Registration> {
        if !provider::matches_spec(&prepared, &spec) {
            return Err(Error::Configuration(
                "Lua准备结果与提交声明失配".into(),
            ));
        }
        tools.attach(self.application.clone())?;
        tools.register(
            spec,
            ProviderTool::prepared(self.application.clone(), prepared),
        )
    }
    /// 拥有独立宿主时关闭并排空 Application，复用宿主时直接完成。
    pub async fn close(&self) -> Result<()> {
        if !self.owns_host {
            return Ok(());
        }
        self.application.shutdown().await.map_err(provider::bridge)
    }
    /// 将运行时 fiber 快照投影为组件状态，保留所有权、依赖代次及阻塞原因。
    pub async fn status(&self) -> Result<Vec<ComponentStatus>> {
        let snapshot = self
            .application
            .runtime()
            .status()
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        let name = |key| {
            self.application
                .interfaces()
                .name_for(key)
                .unwrap_or_else(|| format!("{key:?}"))
        };
        Ok(snapshot
            .fibers
            .iter()
            .map(|fiber| ComponentStatus {
                requires: fiber.required.iter().map(|key| name(*key)).collect(),
                optional: fiber.optional.iter().map(|key| name(*key)).collect(),
                provides: fiber.provided.iter().map(|key| name(*key)).collect(),
                id: format!("{:?}", fiber.id),
                parent: fiber.parent.map(|parent| format!("{parent:?}")),
                retired: fiber.retired,
                pending_effects: fiber.pending_effects,
                failed_effect: fiber.failed_effect.clone(),
                error: fiber.error.as_ref().map(ToString::to_string),
                dependencies: fiber
                    .dependencies
                    .iter()
                    .map(|(slot, binding)| crate::ComponentDependency {
                        slot: name(*slot),
                        provider: snapshot
                            .get(binding.fiber)
                            .map(|provider| provider.name.clone())
                            .unwrap_or_default(),
                        provider_id: format!("{:?}", binding.fiber),
                        epoch: binding.epoch,
                    })
                    .collect(),
                name: fiber.name.clone(),
                state: format!("{:?}", fiber.state),
                epoch: fiber.epoch,
                blockers: fiber
                    .blockers
                    .iter()
                    .map(|blocker| format!("{blocker:?}"))
                    .collect(),
            })
            .collect())
    }
}
