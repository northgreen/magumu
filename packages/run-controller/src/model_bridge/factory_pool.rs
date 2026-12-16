//! 同连接每工作域一个长寿命工厂；按真实调用者选择，创建future合并等待者。
use super::factory::FactoryExports;
use super::factory_creation::{Creation, Creations};
use crate::*;
use composition_compat::portable::ServiceRef;
use composition_compat::{GuestContext, LocalExecutor};
use magumu_model::Factory;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

pub(crate) enum Factories {
    Single(ServiceRef<Factory>),
    Pool(Rc<FactoryPool>),
}
impl From<ServiceRef<Factory>> for Factories {
    fn from(value: ServiceRef<Factory>) -> Self {
        Self::Single(value)
    }
}
impl Factories {
    pub(super) async fn paged_for_caller(
        &self,
        caller: &GuestContext,
    ) -> Result<Option<ServiceRef<magumu_model::service::PagedCountFactory>>>
    {
        match self {
            Self::Single(_) => Ok(None),
            Self::Pool(pool) => Ok(Some(pool.for_caller(caller).await?.1)),
        }
    }

    pub(crate) async fn for_caller(
        &self,
        caller: &GuestContext,
    ) -> Result<ServiceRef<Factory>> {
        match self {
            Self::Single(factory) => Ok(factory.clone()),
            Self::Pool(pool) => Ok(pool.for_caller(caller).await?.0),
        }
    }
}

pub(crate) struct FactoryPool {
    application: Application,
    owner: GuestContext,
    executor: LocalExecutor,
    provider: magumu_model::ProviderSettings,
    calibration: magumu_model::service::CalibrationStore,
    entries: Creations<FactoryExports>,
}
impl FactoryPool {
    pub(crate) fn new(
        application: Application,
        owner: GuestContext,
        executor: LocalExecutor,
        mut provider: magumu_model::ProviderSettings,
    ) -> Self {
        // 外围ProviderFactory拥有唯一全局配额及重试裁决。
        provider.retry = magumu_model::RetryPolicy::default();
        Self {
            application,
            owner,
            executor,
            provider,
            calibration: Default::default(),
            entries: Rc::new(RefCell::new(BTreeMap::new())),
        }
    }
    async fn for_caller(
        &self,
        caller: &GuestContext,
    ) -> Result<FactoryExports> {
        let domain = super::factory::placement(
            &self.application,
            caller,
            &self.provider,
        )?;
        let key = domain.as_ref().map(|domain| domain.id().get());
        let pending = self
            .entries
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| {
                let application = self.application.clone();
                let owner = self.owner.clone();
                let executor = self.executor.clone();
                let provider = self.provider.clone();
                let calibration = self.calibration.clone();
                Creation::start(
                    self.owner.clone(),
                    self.entries.clone(),
                    key,
                    Box::pin(async move {
                        super::factory::create_on(
                            &application,
                            owner,
                            executor,
                            provider,
                            domain,
                            calibration,
                        )
                        .await
                    }),
                )
            })
            .clone();
        pending.wait().await
    }
}
impl super::factory_cache::Pending for Rc<FactoryPool> {
    fn pending(&self) -> bool {
        self.entries.borrow().values().any(Creation::pending)
    }
}
