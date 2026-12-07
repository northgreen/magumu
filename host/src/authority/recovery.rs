//! 可信原生门面的恢复只重新绑定服务，不重建稳定业务引擎
use super::*;
use composition_core::{DiscoveryChange, RealmId};
use std::rc::Weak;

#[derive(Default)]
pub(crate) struct Registry {
    entries: RefCell<BTreeMap<String, Weak<Store>>>,
    operation: tokio::sync::Mutex<()>,
}
impl Registry {
    pub(super) fn register(&self, name: &str, authority: &Authority) {
        self.entries
            .borrow_mut()
            .insert(name.into(), Rc::downgrade(&authority.0));
    }
    fn get(&self, name: &str) -> Result<Authority> {
        self.entries
            .borrow()
            .get(name)
            .and_then(Weak::upgrade)
            .map(Authority)
            .ok_or_else(|| {
                Error::InvalidOperation(format!("没有稳定原生状态权威：{name}"))
            })
    }
}
#[derive(Clone)]
pub(super) struct Installation {
    pub application: Application,
    pub owner: GuestContext,
    pub name: String,
    pub dependencies: Vec<String>,
}
impl Application {
    /// 下一次实际调用同步发现远端撤权，不依赖后台轮询
    pub async fn recover_revoked_authority(
        &self,
        name: &str,
        interface: &str,
    ) -> Result<bool> {
        let _operation = self.0.authorities.operation.lock().await;
        let Some(previous) = self.provider(interface).await? else {
            return Ok(false);
        };
        let scope = self
            .scope_root("authority.revocation-check", vec![interface.into()])
            .await?;
        let object = scope.require(interface).await?;
        let revoked =
            matches!(object.check_grants(), Err(Error::CapabilityRevoked));
        scope.close().await?;
        if !revoked {
            return Ok(false);
        }
        self.0.authorities.get(name)?.recover().await?;
        self.runtime().request_dispose(previous.fiber)?;
        Ok(true)
    }
    /// 可信宿主读取原稳定控制面；弱引用失效或未安装返回明确错误
    pub fn authority_source(&self, name: &str) -> Result<Object> {
        let authority = self.0.authorities.get(name)?;
        let (executor, owner, _) = authority
            .0
            .continuity
            .borrow()
            .clone()
            .ok_or(Error::Closed)?;
        authority.control(&executor, owner, name)
    }
    /// 串行重装可信原生门面并原子切换发现，不重建稳定状态或重放Run
    pub async fn recover_authority(
        &self,
        name: &str,
    ) -> Result<AuthorityStatus> {
        let _operation = self.0.authorities.operation.lock().await;
        self.0.authorities.get(name)?.recover().await
    }
}
impl Authority {
    async fn recover(&self) -> Result<AuthorityStatus> {
        let Installation {
            application: app,
            owner,
            name,
            dependencies,
        } = self.0.installation.borrow().clone().ok_or(Error::Closed)?;
        let control = self.control(&app.executor(), owner.clone(), &name)?;
        let mut contracts = self
            .0
            .services
            .values()
            .map(|object| object.contract().clone())
            .collect::<Vec<_>>();
        contracts.push(Self::contract(&name));
        let names = contracts
            .iter()
            .map(|contract| contract.interface.key())
            .collect::<Vec<_>>();
        let dependencies = dependencies
            .iter()
            .map(|name| {
                app.interfaces().describe(name).map(|target| {
                    composition_compat::Requirement {
                        target,
                        presence: composition_compat::Presence::Required,
                    }
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let authority = self.clone();
        let assembly = crate::PreparedAssembly::new(
            contracts,
            dependencies,
            move |owner, executor| {
                let (authority, control) = (authority.clone(), control.clone());
                Box::pin(async move {
                    authority.recovery_exports(owner, executor, control)
                })
            },
        )?;
        let realm = RealmId::new();
        let mut staging = owner.view();
        let mut expected = Vec::new();
        for name in &names {
            let key = app.interfaces().service_key(name)?;
            expected
                .push((key, app.runtime().provider(key, owner.view()).await?));
            staging = staging.isolate_service(key, realm);
        }
        let component = assembly.component(app.executor(), app.interfaces())?;
        let root = app
            .mount_in_view(&owner, component, staging.clone())
            .await?;
        let result =
            Self::publish_recovery(&app, &owner, staging, expected).await;
        let commit = match result {
            Ok(commit) => commit,
            Err(error) => {
                app.runtime().request_dispose(root)?;
                return Err(error);
            }
        };
        for old in commit.displaced {
            app.runtime().request_dispose(old)?;
        }
        self.0.quiesced.set(false);
        self.0.imported.set(false);
        self.0.revision.set(self.0.revision.get() + 1);
        self.0.idle.notify_waiters();
        Ok(AuthorityStatus {
            revision: self.0.revision.get(),
            quiesced: false,
            in_flight: self.0.in_flight.get(),
        })
    }

    fn recovery_exports(
        &self,
        owner: GuestContext,
        executor: LocalExecutor,
        control: Object,
    ) -> Result<Vec<Object>> {
        let mut objects = Vec::new();
        for source in self.0.services.values() {
            objects.push(self.facade(
                &executor,
                owner.clone(),
                source.clone(),
            )?);
        }
        objects.push(control.forward(&executor, owner)?);
        Ok(objects)
    }

    async fn publish_recovery(
        app: &Application,
        owner: &GuestContext,
        staging: composition_core::View,
        expected: Vec<(
            composition_core::ServiceKey,
            Option<composition_core::BindingId>,
        )>,
    ) -> Result<composition_core::DiscoveryCommit> {
        let mut changes = Vec::new();
        for (key, expected) in expected {
            let candidate = app
                .runtime()
                .provider(key, staging.clone())
                .await?
                .ok_or(Error::Closed)?;
            changes.push(DiscoveryChange {
                key,
                expected,
                candidate,
                view: owner.view(),
            });
        }
        let revision = app.runtime().discovery_revision().await?;
        app.runtime()
            .cutover(revision, changes)
            .await
            .map_err(Error::from)
    }
}
