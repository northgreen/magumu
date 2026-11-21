//! 依赖绑定在挂载前固定，激活只解析既定绑定；单接口与多接口共用原core装配路径
use crate::Application;
use composition_compat::{
    Contract, Error, GuestContext, LocalExecutor, LocalFuture, Object, Result,
};
use composition_core::FiberId;
use std::{collections::BTreeMap, rc::Rc};

pub trait ComponentAssembly: Sized + 'static {
    type Inputs: Clone + 'static;
    fn prepare(inputs: Self::Inputs) -> Result<PreparedAssembly>;
}
type Factory = dyn Fn(GuestContext, LocalExecutor) -> LocalFuture<Result<Vec<Object>>>;
#[derive(Clone)]
pub struct PreparedAssembly {
    contracts: Vec<Contract>,
    dependencies: Vec<Contract>,
    factory: Rc<Factory>,
}
impl PreparedAssembly {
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
            factory: Rc::new(factory),
        })
    }
    pub fn contracts(&self) -> &[Contract] {
        &self.contracts
    }
    pub fn dependencies(&self) -> &[Contract] {
        &self.dependencies
    }
}
#[derive(Clone)]
pub struct InstalledComponent {
    pub component: FiberId,
    pub interfaces: Vec<String>,
    application: Application,
}
impl InstalledComponent {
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
    pub async fn retire(&self) -> Result<()> {
        self.application.retire(self.component).await
    }
}
impl Application {
    pub async fn install<T: ComponentAssembly>(
        &self,
        inputs: T::Inputs,
    ) -> Result<InstalledComponent> {
        self.install_prepared_in(&self.root()?, T::prepare(inputs)?)
            .await
    }
    pub async fn install_in<T: ComponentAssembly>(
        &self,
        parent: &GuestContext,
        inputs: T::Inputs,
    ) -> Result<InstalledComponent> {
        self.install_prepared_in(parent, T::prepare(inputs)?).await
    }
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
        let names = prepared
            .contracts
            .iter()
            .map(|c| c.interface.key())
            .collect();
        let dependencies = prepared
            .dependencies
            .iter()
            .map(|c| c.interface.key())
            .collect();
        for contract in &prepared.dependencies {
            self.interfaces().declare_contract(contract.clone())?;
        }
        let factory = prepared.factory;
        let component = self
            .provide_bundle_in(
                parent,
                prepared.contracts,
                dependencies,
                move |owner, executor| factory(owner, executor),
            )
            .await?;
        Ok(InstalledComponent {
            component,
            interfaces: names,
            application: self.clone(),
        })
    }
}
