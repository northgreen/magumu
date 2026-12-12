//! 可信原生门面的恢复只重新绑定服务，不重建稳定业务引擎
use super::*;
use composition_core::{DiscoveryChange, RealmId};
use std::rc::Weak;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub(crate) struct Registry {
    entries: Arc<Mutex<BTreeMap<String, Entry>>>,
    operation: Arc<tokio::sync::Mutex<()>>,
}
#[derive(Clone)]
struct Entry {
    liveness: std::sync::Weak<()>,
    source: Object,
    recovery: Object,
}
impl Registry {
    pub(super) fn register(
        &self,
        name: &str,
        authority: &Authority,
    ) -> Result<()> {
        let (executor, owner, _) = authority
            .0
            .continuity
            .borrow()
            .clone()
            .ok_or(Error::Closed)?;
        let source = weak_control(authority, &executor, owner.clone(), name)?;
        let recovery = Rc::new(Recovery {
            authority: Rc::downgrade(&authority.0),
        })
        .export_owned(
            &executor,
            owner.core_owner(),
            Recovery::interface_id(),
        )?;
        self.entries.lock().expect("权威登记锁").insert(
            name.into(),
            Entry {
                liveness: Arc::downgrade(&authority.0.liveness),
                source,
                recovery,
            },
        );
        Ok(())
    }
    fn get(&self, name: &str) -> Result<Entry> {
        self.entries
            .lock()
            .expect("权威登记锁")
            .get(name)
            .filter(|entry| entry.liveness.upgrade().is_some())
            .cloned()
            .ok_or_else(|| {
                Error::InvalidOperation(format!("没有稳定原生状态权威：{name}"))
            })
    }
}
fn weak_control(
    authority: &Authority,
    executor: &LocalExecutor,
    owner: GuestContext,
    name: &str,
) -> Result<Object> {
    let authority = Rc::downgrade(&authority.0);
    let local = executor.clone();
    let binding = owner.clone();
    let name = name.to_owned();
    Object::export_owner(
        executor,
        owner.core_owner(),
        Authority::contract(&name),
        move |caller, method, args| {
            let (authority, local, binding, name) = (
                authority.clone(),
                local.clone(),
                binding.clone(),
                name.clone(),
            );
            Box::pin(async move {
                let authority =
                    authority.upgrade().map(Authority).ok_or(Error::Closed)?;
                let control = authority.control(&local, binding, &name)?;
                Ok(match control.invoke(&caller, &method, args).await {
                    Ok(value) => Effect::read(value),
                    Err(error) => Effect::failed(error, None),
                })
            })
        },
    )
}
struct Recovery {
    authority: Weak<Store>,
}
#[component_interface(
    namespace = "composition",
    name = "authority_recovery",
    version = 1
)]
impl Recovery {
    /// 通过原域弱引用恢复同一稳定状态权威。
    pub async fn recover(
        &self,
    ) -> Result<composition_compat::TypedEffect<AuthorityStatus>> {
        // 恢复失败属于业务结果，放入 Effect 保留原始错误类型。
        let value = async {
            let authority = self
                .authority
                .upgrade()
                .map(Authority)
                .ok_or(Error::Closed)?;
            authority.recover().await
        }
        .await;
        Ok(composition_compat::TypedEffect { value, undo: None })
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
        self.recover_registered(name).await?;
        self.runtime().request_dispose(previous.fiber)?;
        Ok(true)
    }
    /// 可信宿主读取原稳定控制面；弱引用失效或未安装返回明确错误
    pub fn authority_source(&self, name: &str) -> Result<Object> {
        Ok(self.0.authorities.get(name)?.source)
    }
    /// 串行重装可信原生门面并原子切换发现，不重建稳定状态或重放Run
    pub async fn recover_authority(
        &self,
        name: &str,
    ) -> Result<AuthorityStatus> {
        let _operation = self.0.authorities.operation.lock().await;
        self.recover_registered(name).await
    }
    async fn recover_registered(&self, name: &str) -> Result<AuthorityStatus> {
        let entry = self.0.authorities.get(name)?;
        RecoveryClient::new(entry.recovery, self.root()?)?
            .recover()
            .await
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
