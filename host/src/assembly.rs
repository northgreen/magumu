//! 依赖绑定在挂载前固定，激活只解析既定绑定；单接口与多接口共用原core装配路径
use crate::Application;
use composition_compat::{
    Contract, Definition, Effect, Error, GuestContext, Interfaces, Loader, LocalExecutor,
    LocalFuture, Object, Result, Value,
};
use composition_core::FiberId;
use std::{collections::BTreeMap, rc::Rc};

/// 准备阶段的组件装配协议；不在prepare执行激活或业务任务
pub trait ComponentAssembly: Sized + 'static {
    /// 可信宿主输入，允许Rc，不要求Send或序列化
    type Inputs: Clone + 'static;
    /// 固定依赖身份和导出契约；定义非法返回错误，不挂载组件
    fn prepare(inputs: Self::Inputs) -> Result<PreparedAssembly>;
}
type Factory = dyn Fn(GuestContext, LocalExecutor) -> LocalFuture<Result<Vec<Object>>>;
type NativeFactory = dyn Fn(GuestContext, Value) -> LocalFuture<Result<Effect>>;
#[derive(Clone)]
enum ActivationFactory {
    Objects(Rc<Factory>),
    Native {
        definition: Definition,
        factory: Rc<NativeFactory>,
    },
}
/// 已校验声明和可重复激活的工厂；不持有当前代次的业务实例
#[derive(Clone)]
pub struct PreparedAssembly {
    contracts: Vec<Contract>,
    dependencies: Vec<Contract>,
    factory: ActivationFactory,
}
impl PreparedAssembly {
    /// 检查非空导出、唯一身份并去重相同依赖；冲突指纹返回错误
    ///
    /// factory仅在激活时执行；部分初始化成功的资源仍须受管登记
    pub fn new<F>(contracts: Vec<Contract>, dependencies: Vec<Contract>, factory: F) -> Result<Self>
    where
        F: Fn(GuestContext, LocalExecutor) -> LocalFuture<Result<Vec<Object>>> + 'static,
    {
        if contracts.is_empty() {
            return Err(Error::InvalidDefinition("装配必须声明提供接口".into()));
        }
        let mut provided = BTreeMap::new();
        for contract in &contracts {
            contract.validate()?;
            if provided.insert(contract.interface.key(), ()).is_some() {
                return Err(Error::InvalidDefinition("装配提供接口重复".into()));
            }
        }
        let mut required: BTreeMap<String, Contract> = BTreeMap::new();
        for contract in dependencies {
            contract.validate()?;
            let name = contract.interface.key();
            if let Some(previous) = required.get(&name)
                && previous.fingerprint()? != contract.fingerprint()?
            {
                return Err(Error::ContractMismatch(name));
            }
            required.insert(name, contract);
        }
        Ok(Self {
            contracts,
            dependencies: required.into_values().collect(),
            factory: ActivationFactory::Objects(Rc::new(factory)),
        })
    }
    /// 准备时固定的完整导出集合
    pub fn contracts(&self) -> &[Contract] {
        &self.contracts
    }
    /// 去重并核对指纹后的依赖契约
    pub fn dependencies(&self) -> &[Contract] {
        &self.dependencies
    }
    /// 动态语言可能发布未知契约或返回Continue；保留Effect边界，不强制伪造Rust对象
    pub fn native<F>(
        mut definition: Definition,
        interfaces: &Interfaces,
        factory: F,
    ) -> Result<Self>
    where
        F: Fn(GuestContext, Value) -> LocalFuture<Result<Effect>> + 'static,
    {
        let mut names = std::collections::BTreeSet::new();
        definition.inject.retain(|name| names.insert(name.clone()));
        let dependencies = definition
            .inject
            .iter()
            .map(|name| interfaces.describe(name))
            .collect::<Result<Vec<_>>>()?;
        let contracts = definition
            .provide
            .iter()
            .filter_map(|name| interfaces.describe(name).ok())
            .collect();
        Ok(Self {
            contracts,
            dependencies,
            factory: ActivationFactory::Native {
                definition,
                factory: Rc::new(factory),
            },
        })
    }
    /// 向指定目录登记契约并建立core定义，不激活；目录冲突返回错误
    pub fn component(
        &self,
        executor: LocalExecutor,
        interfaces: Interfaces,
    ) -> Result<composition_core::Component> {
        for contract in self.contracts.iter().chain(&self.dependencies) {
            interfaces.declare_contract(contract.clone())?;
        }
        let loader = Loader::new(executor.clone(), interfaces);
        match &self.factory {
            ActivationFactory::Native {
                definition,
                factory,
            } => {
                let factory = factory.clone();
                loader.native(definition.clone(), move |owner, value| {
                    factory(owner, value)
                })
            }
            ActivationFactory::Objects(factory) => {
                let provided = self
                    .contracts
                    .iter()
                    .map(|c| c.interface.key())
                    .collect::<Vec<_>>();
                let expected = provided
                    .iter()
                    .cloned()
                    .collect::<std::collections::BTreeSet<_>>();
                let definition = Definition {
                    name: format!("assembly:{}", provided[0]),
                    backend: "native".into(),
                    source: String::new(),
                    inject: self
                        .dependencies
                        .iter()
                        .map(|c| c.interface.key())
                        .collect(),
                    provide: provided,
                };
                let factory = factory.clone();
                loader.native(definition, move |owner, _| {
                    let (factory, executor, expected) =
                        (factory.clone(), executor.clone(), expected.clone());
                    Box::pin(async move {
                        let objects = factory(owner.clone(), executor.clone()).await?;
                        let actual = objects
                            .iter()
                            .map(|object| object.contract().interface.key())
                            .collect::<std::collections::BTreeSet<_>>();
                        if actual != expected || objects.len() != expected.len() {
                            return Err(Error::InvalidContract("工厂返回接口与声明不一致".into()));
                        }
                        for object in objects {
                            owner.provide_object(&executor, object).await?;
                        }
                        Ok(Effect::read(Value::Null))
                    })
                })
            }
        }
    }
}
/// 已安装的真实组件管理句柄；多接口共享一个owner，Drop不替代显式退役
#[derive(Clone)]
pub struct InstalledComponent {
    /// core所有权实例身份
    pub component: FiberId,
    /// 该实例声明的版本化导出名称
    pub interfaces: Vec<String>,
    application: Application,
}
impl InstalledComponent {
    pub(crate) fn mounted(
        application: Application,
        component: FiberId,
        interfaces: Vec<String>,
    ) -> Self {
        Self {
            application,
            component,
            interfaces,
        }
    }
    /// 单接口旧管理门面复用同一组件身份，不重复挂载服务
    pub fn into_service(self) -> Result<crate::Service> {
        if self.interfaces.len() != 1 {
            return Err(Error::InvalidDefinition(
                "多接口组件不能转换为单服务".into(),
            ));
        }
        Ok(crate::Service {
            interface: self.interfaces[0].clone(),
            component: self.component,
            application: self.application,
        })
    }
    /// 等待该组件及所有后代排空并移除；清理故障保留原资源
    pub async fn retire(&self) -> Result<()> {
        self.application.retire(self.component).await
    }
}
impl Application {
    /// 在应用根准备并安装类型化组件，返回前等待Active
    pub async fn install<T: ComponentAssembly>(
        &self,
        inputs: T::Inputs,
    ) -> Result<InstalledComponent> {
        self.install_prepared_in(&self.root()?, T::prepare(inputs)?)
            .await
    }
    /// 在同一Runtime父作用域安装组件，依赖解析沿父视图进行
    pub async fn install_in<T: ComponentAssembly>(
        &self,
        parent: &GuestContext,
        inputs: T::Inputs,
    ) -> Result<InstalledComponent> {
        self.install_prepared_in(parent, T::prepare(inputs)?).await
    }
    /// 先核对应用目录契约再挂载，取消等待会请求回收未完成的新树
    pub async fn install_prepared_in(
        &self,
        parent: &GuestContext,
        prepared: PreparedAssembly,
    ) -> Result<InstalledComponent> {
        if !parent.belongs_to(&self.runtime()) {
            return Err(Error::InvalidDefinition(
                "装配父作用域属于其他Runtime".into(),
            ));
        }
        // 先检查全部既有契约，再注册，避免一个坏依赖覆盖现有描述
        for contract in prepared.contracts.iter().chain(&prepared.dependencies) {
            if let Ok(previous) = self.interfaces().describe(&contract.interface.key())
                && previous.fingerprint()? != contract.fingerprint()?
            {
                return Err(Error::ContractMismatch(contract.interface.key()));
            }
        }
        let names = match &prepared.factory {
            ActivationFactory::Objects(_) => prepared
                .contracts
                .iter()
                .map(|c| c.interface.key())
                .collect(),
            ActivationFactory::Native { definition, .. } => definition.provide.clone(),
        };
        let definition = prepared.component(self.executor(), self.interfaces())?;
        let component = self.mount_in(parent, definition).await?;
        Ok(InstalledComponent {
            component,
            interfaces: names,
            application: self.clone(),
        })
    }
}
