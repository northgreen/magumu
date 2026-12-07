//! 依赖绑定在挂载前固定，激活只解析既定绑定；单接口与多接口共用原core装配路径
use crate::Application;
use composition_compat::{
    Contract, Definition, Effect, Error, GuestContext, Interfaces, Loader,
    LocalExecutor, LocalFuture, Object, Presence, Requirement, Result, Value,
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
type Factory =
    dyn Fn(GuestContext, LocalExecutor) -> LocalFuture<Result<Vec<Object>>>;
type NativeFactory = dyn Fn(GuestContext, Value) -> LocalFuture<Result<Effect>>;
type EffectFactory =
    dyn Fn(GuestContext, LocalExecutor) -> LocalFuture<Result<Effect>>;
#[derive(Clone)]
enum ActivationFactory {
    Objects(Rc<Factory>),
    Effects(Rc<EffectFactory>),
    Native {
        definition: Definition,
        factory: Rc<NativeFactory>,
    },
}
/// 已校验声明和可重复激活的工厂；不持有当前代次的业务实例
#[derive(Clone)]
pub struct PreparedAssembly {
    contracts: Vec<Contract>,
    dependencies: Vec<Requirement<Contract>>,
    factory: ActivationFactory,
    children: Vec<PreparedAssembly>,
    retained: Vec<Rc<dyn std::any::Any>>,
}
impl PreparedAssembly {
    /// 检查非空导出、唯一身份并去重相同依赖；冲突指纹返回错误
    ///
    /// factory仅在激活时执行；部分初始化成功的资源仍须受管登记
    pub fn new<F>(
        contracts: Vec<Contract>,
        dependencies: Vec<Requirement<Contract>>,
        factory: F,
    ) -> Result<Self>
    where
        F: Fn(GuestContext, LocalExecutor) -> LocalFuture<Result<Vec<Object>>>
            + 'static,
    {
        if contracts.is_empty() {
            return Err(Error::InvalidDefinition(
                "装配必须声明提供接口".into(),
            ));
        }
        let mut provided = BTreeMap::new();
        for contract in &contracts {
            contract.validate()?;
            if provided.insert(contract.interface.key(), ()).is_some() {
                return Err(Error::InvalidDefinition(
                    "装配提供接口重复".into(),
                ));
            }
        }
        let mut required: BTreeMap<String, Requirement<Contract>> =
            BTreeMap::new();
        for mut dependency in dependencies {
            let contract = &dependency.target;
            contract.validate()?;
            let name = contract.interface.key();
            if let Some(previous) = required.get(&name)
                && previous.target.fingerprint()? != contract.fingerprint()?
            {
                return Err(Error::ContractMismatch(name));
            }
            if required
                .get(&name)
                .is_some_and(|previous| previous.presence == Presence::Required)
            {
                dependency.presence = Presence::Required;
            }
            required.insert(name, dependency);
        }
        Ok(Self {
            contracts,
            dependencies: required.into_values().collect(),
            factory: ActivationFactory::Objects(Rc::new(factory)),
            children: Vec::new(),
            retained: Vec::new(),
        })
    }
    /// 完整结果及初始化回执共用同一边界，输出失败仍交内核清理
    pub fn effects<F>(
        contracts: Vec<Contract>,
        dependencies: Vec<Requirement<Contract>>,
        factory: F,
    ) -> Result<Self>
    where
        F: Fn(GuestContext, LocalExecutor) -> LocalFuture<Result<Effect>>
            + 'static,
    {
        let mut prepared = Self::new(contracts, dependencies, |_, _| {
            Box::pin(async { Ok(Vec::new()) })
        })?;
        prepared.factory = ActivationFactory::Effects(Rc::new(factory));
        Ok(prepared)
    }
    /// 子图归真实core所有权管理；安装等待整树就绪
    pub fn with_children(mut self, children: Vec<Self>) -> Self {
        self.children = children;
        self
    }
    /// 让宿主资源随工厂和真实所有权树存活，包括旧代次的异步清理及Faulted。
    ///
    /// 此方法只保活，不授予目录或调用权限；例如独立代码Scope不能在候选
    /// 提交后因管理记录被替换而提前释放。资源在最后一份工厂释放后析构。
    pub fn retain<T: 'static>(mut self, resource: T) -> Self {
        self.retained.push(Rc::new(resource));
        self
    }
    fn node_count(&self) -> usize {
        1 + self.children.iter().map(Self::node_count).sum::<usize>()
    }
    /// 等待冻结装配的完整真实所有权树就绪，不以根Active替代子树验收。
    pub async fn wait_ready(
        &self,
        app: &Application,
        root: FiberId,
    ) -> Result<()> {
        crate::portable_assembly::wait_graph(app, root, self.node_count()).await
    }

    /// 先核对整树契约再登记到唯一目录，供复制受限目录之前调用。
    pub fn register_contracts(&self, interfaces: &Interfaces) -> Result<()> {
        let mut contracts = BTreeMap::new();
        self.collect_contracts(&mut contracts)?;
        for (name, contract) in &contracts {
            if let Ok(previous) = interfaces.describe(name)
                && previous.fingerprint()? != contract.fingerprint()?
            {
                return Err(Error::ContractMismatch(name.clone()));
            }
        }
        for contract in contracts.into_values() {
            interfaces.declare_contract(contract)?;
        }
        Ok(())
    }

    fn collect_contracts(
        &self,
        contracts: &mut BTreeMap<String, Contract>,
    ) -> Result<()> {
        for contract in self.all_contracts() {
            let name = contract.interface.key();
            if let Some(previous) = contracts.get(&name)
                && previous.fingerprint()? != contract.fingerprint()?
            {
                return Err(Error::ContractMismatch(name));
            }
            contracts.insert(name, contract.clone());
        }
        for child in &self.children {
            child.collect_contracts(contracts)?;
        }
        Ok(())
    }
    /// 准备时固定的完整导出集合
    pub fn contracts(&self) -> &[Contract] {
        &self.contracts
    }
    /// 去重并核对指纹后的依赖契约
    pub fn dependencies(&self) -> &[Requirement<Contract>] {
        &self.dependencies
    }
    fn all_contracts(&self) -> impl Iterator<Item = &Contract> {
        self.contracts.iter().chain(
            self.dependencies
                .iter()
                .map(|dependency| &dependency.target),
        )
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
        let mut names = BTreeMap::<String, Presence>::new();
        for dependency in &definition.inject {
            names
                .entry(dependency.target.clone())
                .and_modify(|presence| {
                    if dependency.presence == Presence::Required {
                        *presence = Presence::Required;
                    }
                })
                .or_insert(dependency.presence);
        }
        definition.inject = names
            .into_iter()
            .map(|(target, presence)| Requirement { target, presence })
            .collect();
        let dependencies = definition
            .inject
            .iter()
            .map(|dependency| {
                Ok(Requirement {
                    target: interfaces.describe(&dependency.target)?,
                    presence: dependency.presence,
                })
            })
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
            children: Vec::new(),
            retained: Vec::new(),
        })
    }
    /// 向指定目录登记契约并建立core定义，不激活；目录冲突返回错误
    pub fn component(
        &self,
        executor: LocalExecutor,
        interfaces: Interfaces,
    ) -> Result<composition_core::Component> {
        for contract in self.all_contracts() {
            interfaces.declare_contract(contract.clone())?;
        }
        let children = self
            .children
            .iter()
            .map(|child| child.component(executor.clone(), interfaces.clone()))
            .collect::<Result<Vec<_>>>()?;
        let loader = Loader::new(executor.clone(), interfaces);
        let definition = match &self.factory {
            ActivationFactory::Native { definition, .. } => definition.clone(),
            _ => self.definition(),
        };
        let (factory, expected) =
            (self.factory.clone(), self.contracts.clone());
        let retained = self.retained.clone();
        loader.native(definition, move |owner, input| {
            // core在整树清理/移除前持有工厂，代码Scope因此覆盖每个旧回执。
            let _retained = &retained;
            Box::pin(activate_factory(
                factory.clone(),
                owner,
                input,
                executor.clone(),
                expected.clone(),
                children.clone(),
            ))
        })
    }
    fn definition(&self) -> Definition {
        Definition {
            name: format!("assembly:{}", self.contracts[0].interface.key()),
            backend: "native".into(),
            source: String::new(),
            inject: self
                .dependencies
                .iter()
                .map(|dependency| Requirement {
                    target: dependency.target.interface.key(),
                    presence: dependency.presence,
                })
                .collect(),
            provide: self.contracts.iter().map(|c| c.interface.key()).collect(),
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
    /// 在应用根挂载已冻结的本地或模块装配，等待整棵子图Active
    pub async fn install_prepared(
        &self,
        prepared: PreparedAssembly,
    ) -> Result<InstalledComponent> {
        self.install_prepared_in(&self.root()?, prepared).await
    }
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
        for contract in prepared.all_contracts() {
            if let Ok(previous) =
                self.interfaces().describe(&contract.interface.key())
                && previous.fingerprint()? != contract.fingerprint()?
            {
                return Err(Error::ContractMismatch(contract.interface.key()));
            }
        }
        let names = match &prepared.factory {
            ActivationFactory::Objects(_) | ActivationFactory::Effects(_) => {
                prepared
                    .contracts
                    .iter()
                    .map(|c| c.interface.key())
                    .collect()
            }
            ActivationFactory::Native { definition, .. } => {
                definition.provide.clone()
            }
        };
        let definition =
            prepared.component(self.executor(), self.interfaces())?;
        let component = self.mount_in(parent, definition).await?;
        // mount只保护根Active之前；交付整树句柄前持续保留取消回收责任。
        // 显式失败清理也可能被取消，只有清理完成或成功交付才能解除。
        let guard = crate::ScopeLease {
            runtime: self.runtime(),
            id: component,
            released: std::cell::Cell::new(false),
        };
        if let Err(error) = crate::portable_assembly::wait_graph(
            self,
            component,
            prepared.node_count(),
        )
        .await
        {
            self.retire(component).await?;
            guard.released.set(true);
            return Err(error);
        }
        guard.released.set(true);
        Ok(InstalledComponent {
            component,
            interfaces: names,
            application: self.clone(),
        })
    }
}

async fn spawn_children(
    owner: &GuestContext,
    children: Vec<composition_core::Component>,
) -> Result<()> {
    for child in children {
        owner.spawn(child, owner.view()).await?;
    }
    Ok(())
}
/// 工厂闭包仅转交捕获；原生自发布和受检对象结果保持各自边界
async fn activate_factory(
    factory: ActivationFactory,
    owner: GuestContext,
    input: Value,
    executor: LocalExecutor,
    expected: Vec<Contract>,
    children: Vec<composition_core::Component>,
) -> Result<Effect> {
    spawn_children(&owner, children).await?;
    let effect = match factory {
        ActivationFactory::Native { factory, .. } => {
            return factory(owner, input).await;
        }
        ActivationFactory::Effects(factory) => {
            factory(owner.clone(), executor.clone()).await?
        }
        ActivationFactory::Objects(factory) => {
            let objects = factory(owner.clone(), executor.clone()).await?;
            Effect::read(Value::List(
                objects.into_iter().map(Value::Object).collect(),
            ))
        }
    };
    Ok(publish_effect(owner, executor, expected, effect).await)
}
async fn publish_effect(
    owner: GuestContext,
    executor: LocalExecutor,
    contracts: Vec<Contract>,
    effect: Effect,
) -> Effect {
    let value = async {
        let value = composition_compat::portable::assembly::check_exports(
            effect.value?,
            &contracts,
        )?;
        let Value::List(objects) = value else {
            unreachable!()
        };
        for value in objects {
            let Value::Object(object) = value else {
                return Err(Error::ValueType("local component export"));
            };
            owner.provide_object(&executor, object).await?;
        }
        Ok(Value::Null)
    }
    .await;
    Effect {
        value,
        undo: effect.undo,
    }
}
