//! 原生工厂在固定连接域内构造，代码始终归装配owner。
use crate::*;
use composition_compat::portable::{CallContext, ServiceRef};
use composition_compat::{
    ComponentValue, GuestContext, LocalExecutor, WorkerDomain,
};
use magumu_model::{
    Factory,
    service::{CalibrationStore, PagedCountFactory},
};
use std::rc::Rc;

fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("模型工作域：{error}"))
}
struct Blueprint {
    providers: Vec<magumu_model::ProviderSettings>,
    calibration: Option<CalibrationStore>,
}
impl Blueprint {
    fn build(
        self,
        audit: magumu_model::network_audit::Client,
    ) -> magumu_model::Result<Factory> {
        match self.calibration {
            Some(calibration) => Factory::with_calibration(
                self.providers,
                Some(audit),
                calibration,
            ),
            None => Factory::connections(self.providers, Some(audit)),
        }
    }
}

pub(crate) async fn create(
    application: &Application,
    owner: GuestContext,
    executor: LocalExecutor,
    provider: magumu_model::ProviderSettings,
) -> Result<ServiceRef<Factory>> {
    create_many(
        application,
        owner,
        executor,
        Blueprint {
            providers: vec![provider],
            calibration: Some(CalibrationStore::default()),
        },
        None,
        Into::into,
        publish_factory,
    )
    .await
}

pub(super) type FactoryExports =
    (ServiceRef<Factory>, ServiceRef<PagedCountFactory>);

fn publish_factory(
    context: &CallContext,
    factory: Rc<Factory>,
) -> composition_compat::Result<ServiceRef<Factory>> {
    ServiceRef::new(context.publish(factory)?)
}

fn publish_pool_factory(
    context: &CallContext,
    factory: Rc<Factory>,
) -> composition_compat::Result<FactoryExports> {
    let pages = Rc::new(PagedCountFactory::new(factory.clone()));
    Ok((
        publish_factory(context, factory)?,
        ServiceRef::new(context.publish(pages)?)?,
    ))
}

pub(crate) fn placement(
    application: &Application,
    caller: &GuestContext,
    provider: &magumu_model::ProviderSettings,
) -> Result<Option<WorkerDomain>> {
    use std::hash::{Hash, Hasher};
    let Some(domains) = application.workers() else {
        return Ok(None);
    };
    if domains.is_empty() {
        return Err(bridge(composition_compat::Error::Closed));
    }
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    caller.identity().hash(&mut hash);
    provider.name.hash(&mut hash);
    provider.endpoint.hash(&mut hash);
    Ok(Some(
        domains[(hash.finish() as usize) % domains.len()].clone(),
    ))
}

pub(super) async fn create_on(
    application: &Application,
    owner: GuestContext,
    executor: LocalExecutor,
    provider: magumu_model::ProviderSettings,
    domain: Option<WorkerDomain>,
    calibration: CalibrationStore,
) -> Result<FactoryExports> {
    create_many(
        application,
        owner,
        executor,
        Blueprint {
            providers: vec![provider],
            calibration: Some(calibration),
        },
        domain,
        Into::into,
        publish_pool_factory,
    )
    .await
}

pub(crate) async fn connections(
    application: &Application,
    owner: GuestContext,
    executor: LocalExecutor,
    providers: Vec<magumu_model::ProviderSettings>,
    map_failure: fn(magumu_model::Failure) -> Error,
) -> Result<ServiceRef<Factory>> {
    let domain = match providers.first() {
        Some(provider) => placement(application, &owner, provider)?,
        None => None,
    };
    create_many(
        application,
        owner,
        executor,
        Blueprint {
            providers,
            calibration: None,
        },
        domain,
        map_failure,
        publish_factory,
    )
    .await
}

async fn create_many<T: ComponentValue + 'static>(
    application: &Application,
    owner: GuestContext,
    executor: LocalExecutor,
    blueprint: Blueprint,
    domain: Option<WorkerDomain>,
    map_failure: fn(magumu_model::Failure) -> Error,
    publish: fn(&CallContext, Rc<Factory>) -> composition_compat::Result<T>,
) -> Result<T> {
    let Some(domains) = application.workers() else {
        let context = CallContext::local(owner.clone(), owner, executor);
        let factory = blueprint
            .build(magumu_model::network_audit::Client::new(
                application.clone(),
            ))
            .map_err(map_failure)?;
        return publish(&context, Rc::new(factory)).map_err(bridge);
    };
    if domains.is_empty() {
        return Err(bridge(composition_compat::Error::Closed));
    }
    // FNV-1a使无调用者的发现请求按连接身份稳定分片。
    let identity = serde_json::to_vec(&blueprint.providers)?;
    let hash = identity.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    });
    let domain = domain
        .unwrap_or_else(|| domains[(hash as usize) % domains.len()].clone());
    let host = application.execution_handle().map_err(bridge)?;
    let value = owner
        .clone()
        .execute_sized(domain.dispatcher(), identity.len(), move |executor| {
            Box::pin(async move {
                let local = host.local(executor.clone());
                let context =
                    CallContext::local(owner.clone(), owner, executor);
                let result = match blueprint.build(
                    magumu_model::network_audit::Client::in_domain(local),
                ) {
                    Ok(factory) => Ok(publish(&context, Rc::new(factory))?),
                    Err(error) => Err(error.into_call_failure()),
                };
                Ok(composition_compat::Effect::read(result.into_value()?))
            })
        })
        .await
        .map_err(bridge)?;
    std::result::Result::<T, magumu_agent::execution::CallFailure>::from_value(
        value,
    )
    .map_err(bridge)?
    .map_err(|failure| {
        match magumu_model::Failure::from_call_failure(&failure) {
            Some(error) => map_failure(error),
            None => super::service::failure(failure),
        }
    })
}
