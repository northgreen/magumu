//! 显式签发的图管理能力；不出现在普通Kernel中，清单不能自行声明可信
//!
//! 本协议提供主体授权、隔离候选和Runtime发现批次切换。
//! prepare/mount发布前复核授权；撤销不等待Backend编译或组件初始化。
//! 已接受的退役必须排空清理，撤权不撤销其资源回收责任。
// authority状态经显式export/import和quiesce/drain协议转交；
// 发现原子切换不能代替业务状态迁移，也不能重激活旧工厂模拟回滚。
use crate::{Application, InstalledComponent, portable_assembly::PreparedGraph};
use composition_compat::{
    ComponentValue, Error, ExportObject, GuestContext, ObjectRef, Result, Value,
    assembly::AssemblyDefinition, component_interface,
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
mod difference;
mod interface;
mod replacement;
use difference::definition_names;
pub use interface::GraphControlClient;

#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "composition.graph.snapshot", version = 1)]
pub struct GraphSnapshot {
    /// 本控制器的定义/挂载/授权revision，不冒充整个Runtime的全局事务版本
    pub revision: u64,
    pub definitions: Vec<String>,
    pub candidates: Vec<u64>,
    pub instances: Vec<u64>,
}

#[derive(Clone, Debug, ComponentValue)]
#[component_value(name = "composition.graph.difference", version = 1)]
pub struct CandidateDifference {
    pub runtime_revision: u64,
    pub revision: u64,
    pub candidate: u64,
    pub provides: Vec<String>,
    pub requires: Vec<String>,
    pub existing_providers: Vec<String>,
}

#[derive(ComponentValue)]
#[component_value(name = "composition.graph.grant", version = 1)]
pub struct GraphGrant {
    pub id: u64,
    pub control: ObjectRef<GraphControl>,
}

/// 业务错误作为结构化协议值返回，不能经core的字符串错误通道丢失错误类型
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "composition.graph.failure", version = 1)]
pub enum GraphFailure {
    Committed { instance: u64, detail: String },
    Revoked,
    RevisionConflict { expected: u64, actual: u64 },
    ProviderConflict { service_label: String },
    Faulted { detail: String },
    InvalidOperation { message: String },
    Assembly { message: String },
}
pub type GraphReply<T> = std::result::Result<T, GraphFailure>;
impl From<Error> for GraphFailure {
    fn from(error: Error) -> Self {
        match error {
            Error::Committed { instance, detail } => Self::Committed { instance, detail },
            Error::CapabilityRevoked => Self::Revoked,
            Error::RevisionConflict { expected, actual } => {
                Self::RevisionConflict { expected, actual }
            }
            Error::Core(composition_core::Error::RevisionConflict { expected, actual }) => {
                Self::RevisionConflict { expected, actual }
            }
            Error::InvalidOperation(message) => Self::InvalidOperation { message },
            Error::Core(composition_core::Error::ProviderConflict(interface)) => {
                Self::ProviderConflict {
                    service_label: interface.into(),
                }
            }
            Error::Core(composition_core::Error::Faulted(snapshot)) => Self::Faulted {
                detail: format!("{snapshot:?}"),
            },
            Error::Core(composition_core::Error::CleanupFailed(detail)) => Self::Faulted { detail },
            other => Self::Assembly {
                message: other.to_string(),
            },
        }
    }
}

/// 宿主必须在用户批准之后显式构造并委托；本类型没有反序列化或manifest入口
#[derive(Clone)]
pub struct GraphAuthority(Rc<Authority>);
struct Authority {
    application: Application,
    state: RefCell<State>,
    operation: tokio::sync::Mutex<()>,
}
#[derive(Default)]
struct State {
    revision: u64,
    serial: u64,
    grants: BTreeMap<u64, Grant>,
    definitions: BTreeMap<String, AssemblyDefinition>,
    candidates: BTreeMap<u64, Candidate>,
    instances: BTreeMap<u64, InstalledComponent>,
}
#[derive(Clone)]
struct Candidate {
    runtime_revision: u64,
    providers: Vec<(String, Option<composition_core::BindingId>)>,
    revision: u64,
    graph: PreparedGraph,
}
struct Grant {
    capability: composition_compat::CapabilityGrant,
    directory: composition_compat::Interfaces,
    parent: Option<u64>,
    active: bool,
}

impl GraphAuthority {
    pub fn new(application: Application) -> Self {
        Self(Rc::new(Authority {
            application,
            state: RefCell::new(State::default()),
            operation: tokio::sync::Mutex::new(()),
        }))
    }

    /// 无名称黑名单：所委托能力可定义所有产品接口，core类型/生命周期检查仍有效
    pub fn approve_graph_control(&self, owner: GuestContext) -> Result<GraphGrant> {
        self.issue(owner, None)
    }

    /// 仅宿主持有的撤销入口；已签发Object和子委托在下一次调用同时失效
    pub fn revoke(&self, id: u64) -> Result<()> {
        let mut state = self.0.state.borrow_mut();
        let grant = state
            .grants
            .get_mut(&id)
            .ok_or_else(|| Error::InvalidOperation("未知图授权".into()))?;
        grant.active = false;
        grant.capability.revoke();
        state.revision += 1;
        Ok(())
    }

    fn issue(&self, owner: GuestContext, parent: Option<u64>) -> Result<GraphGrant> {
        if !owner.belongs_to(&self.0.application.runtime()) {
            return Err(Error::InvalidDefinition(
                "图授权owner属于其他Runtime".into(),
            ));
        }
        let id = self.next_id()?;
        let capability = if let Some(parent) = parent {
            self.0
                .state
                .borrow()
                .grants
                .get(&parent)
                .ok_or(Error::CapabilityRevoked)?
                .capability
                .delegate()?
        } else {
            composition_compat::CapabilityGrant::default()
        };
        let directory = if let Some(parent) = parent {
            owner
                .interfaces()
                .inherit_grants(&self.0.state.borrow().grants[&parent].directory)?
        } else {
            owner.interfaces()
        };
        let control = Rc::new(GraphControl {
            control: ControlState {
                authority: self.clone(),
                grant: id,
            },
        });
        let object = control.export(
            &self.0.application.executor(),
            owner.with_interfaces(directory.clone()),
        )?;
        self.0.state.borrow_mut().grants.insert(
            id,
            Grant {
                capability,
                directory,
                parent,
                active: true,
            },
        );
        Ok(GraphGrant {
            id,
            control: ObjectRef::new(object)?,
        })
    }

    fn next_id(&self) -> Result<u64> {
        let mut state = self.0.state.borrow_mut();
        state.serial = state
            .serial
            .checked_add(1)
            .ok_or_else(|| Error::InvalidOperation("图身份耗尽".into()))?;
        Ok(state.serial)
    }
}

pub struct GraphControl {
    control: ControlState,
}
struct ControlState {
    authority: GraphAuthority,
    grant: u64,
}

impl ControlState {
    fn directory(&self) -> Result<composition_compat::Interfaces> {
        self.authorize()?;
        let state = self.authority.0.state.borrow();
        let grant = &state.grants[&self.grant];
        self.authority
            .0
            .application
            .interfaces()
            .inherit_grants(&grant.directory)?
            .guarded(grant.capability.clone())
    }
    fn authorize(&self) -> Result<()> {
        let state = self.authority.0.state.borrow();
        let mut current = Some(self.grant);
        while let Some(id) = current {
            let grant = state
                .grants
                .get(&id)
                .filter(|grant| grant.active)
                .ok_or(Error::CapabilityRevoked)?;
            current = grant.parent;
        }
        Ok(())
    }

    fn check_revision(&self, expected: u64) -> Result<()> {
        self.authorize()?;
        let actual = self.authority.0.state.borrow().revision;
        if actual != expected {
            return Err(Error::RevisionConflict { expected, actual });
        }
        Ok(())
    }
}

impl ControlState {
    pub fn inspect(&self) -> Result<GraphSnapshot> {
        self.authorize()?;
        let state = self.authority.0.state.borrow();
        Ok(GraphSnapshot {
            revision: state.revision,
            definitions: state.definitions.keys().cloned().collect(),
            candidates: state.candidates.keys().copied().collect(),
            instances: state.instances.keys().copied().collect(),
        })
    }

    /// 这里存的是未实例化声明；prepare以实际inputs核对输入Schema和整棵子图
    pub fn define(&self, expected_revision: u64, definition: AssemblyDefinition) -> Result<u64> {
        self.check_revision(expected_revision)?;
        definition.request().validate()?;
        let mut state = self.authority.0.state.borrow_mut();
        state
            .definitions
            .insert(definition.name.clone(), definition);
        state.revision += 1;
        Ok(state.revision)
    }

    pub async fn prepare(
        &self,
        expected_revision: u64,
        name: String,
        inputs: Value,
    ) -> Result<u64> {
        self.check_revision(expected_revision)?;
        let _operation = self.authority.0.operation.lock().await;
        self.check_revision(expected_revision)?;
        let definition = self
            .authority
            .0
            .state
            .borrow()
            .definitions
            .get(&name)
            .cloned()
            .ok_or_else(|| Error::InvalidDefinition("未知装配定义".into()))?;
        let prepared = self
            .authority
            .0
            .application
            .prepare_assembly(definition, inputs)
            .await?;
        self.check_revision(expected_revision)?;
        let id = self.authority.next_id()?;
        let app = &self.authority.0.application;
        let mut providers = Vec::new();
        for name in definition_names(prepared.definition()).0 {
            let binding = match app.provider(&name).await {
                Ok(binding) => binding,
                Err(Error::UnknownInterface(_)) => None,
                Err(error) => return Err(error),
            };
            providers.push((name, binding));
        }
        let runtime_revision = app.runtime().discovery_revision().await?;
        self.check_revision(expected_revision)?;
        self.authority.0.state.borrow_mut().candidates.insert(
            id,
            Candidate {
                runtime_revision,
                providers,
                revision: expected_revision,
                graph: prepared,
            },
        );
        Ok(id)
    }

    pub async fn difference(&self, candidate: u64) -> Result<CandidateDifference> {
        self.authorize()?;
        let candidate_graph = self
            .authority
            .0
            .state
            .borrow()
            .candidates
            .get(&candidate)
            .cloned()
            .ok_or_else(|| Error::InvalidOperation("未知装配候选".into()))?;
        self.check_revision(candidate_graph.revision)?;
        let (provides, requires) = definition_names(candidate_graph.graph.definition());
        let mut existing_providers = Vec::new();
        for name in &provides {
            match self.authority.0.application.provider(name).await {
                Ok(Some(_)) => existing_providers.push(name.clone()),
                Ok(None) | Err(Error::UnknownInterface(_)) => {}
                Err(error) => return Err(error),
            }
        }
        self.check_revision(candidate_graph.revision)?;
        Ok(CandidateDifference {
            runtime_revision: candidate_graph.runtime_revision,
            revision: candidate_graph.revision,
            candidate,
            provides,
            requires,
            existing_providers,
        })
    }

    /// 放弃未挂载候选释放编译工厂租约，不执行实例初始化或撤销外部业务写入
    pub fn discard(&self, candidate: u64) -> Result<bool> {
        self.authorize()?;
        let _operation = self
            .authority
            .0
            .operation
            .try_lock()
            .map_err(|_| Error::InvalidOperation("图操作进行中，不能丢弃候选".into()))?;
        Ok(self
            .authority
            .0
            .state
            .borrow_mut()
            .candidates
            .remove(&candidate)
            .is_some())
    }

    /// mount是新增实例，不是替换事务；提供者冲突保留旧实例，不重新激活旧工厂
    pub async fn mount(&self, expected_revision: u64, candidate: u64) -> Result<u64> {
        self.check_revision(expected_revision)?;
        let _operation = self.authority.0.operation.lock().await;
        self.check_revision(expected_revision)?;
        let app = &self.authority.0.application;
        let graph = self
            .authority
            .0
            .state
            .borrow()
            .candidates
            .get(&candidate)
            .cloned()
            .ok_or_else(|| Error::InvalidOperation("未知装配候选".into()))?;
        self.check_revision(graph.revision)?;
        graph.graph.register_contracts(&app.interfaces())?;
        // 产品实例归应用根所有，不能归临时管理调用；撤销能力不等于销毁产品状态
        let installed = graph
            .graph
            .install_in(app, &app.root()?, self.directory()?)
            .await?;
        if let Err(error) = self.check_revision(expected_revision) {
            installed.retire().await?;
            return Err(error);
        }
        let id = self.authority.next_id()?;
        let mut state = self.authority.0.state.borrow_mut();
        state.instances.insert(id, installed);
        state.candidates.remove(&candidate);
        state.revision += 1;
        Ok(id)
    }

    pub async fn retire(&self, expected_revision: u64, instance: u64) -> Result<u64> {
        self.check_revision(expected_revision)?;
        let _operation = self.authority.0.operation.lock().await;
        self.check_revision(expected_revision)?;
        let installed = self
            .authority
            .0
            .state
            .borrow()
            .instances
            .get(&instance)
            .cloned()
            .ok_or_else(|| Error::InvalidOperation("未知装配实例".into()))?;
        installed.retire().await?;
        {
            let mut state = self.authority.0.state.borrow_mut();
            state.instances.remove(&instance);
            state.revision += 1;
        }
        Ok(self.authority.0.state.borrow().revision)
    }

    /// 只向当前已授权调用者签发子能力；撤销祖先将同步使全部后代失效
    pub fn grant(&self, caller: GuestContext) -> Result<GraphGrant> {
        self.authorize()?;
        self.authority.issue(caller, Some(self.grant))
    }

    pub fn revoke(&self, grant: u64) -> Result<()> {
        self.authorize()?;
        let state = self.authority.0.state.borrow();
        let mut current = Some(grant);
        while let Some(id) = current {
            if id == self.grant {
                drop(state);
                return self.authority.revoke(grant);
            }
            current = state.grants.get(&id).and_then(|grant| grant.parent);
        }
        Err(Error::InvalidOperation("不能撤销其他授权树".into()))
    }
}
