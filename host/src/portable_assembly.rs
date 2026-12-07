//! 声明式跨语言子图：prepare冻结全部工厂，activate只实例化，不重新发现Backend
use crate::{Application, PreparedAssembly};
use composition_compat::{
    Effect, Endpoint, Error, GuestContext, Interfaces, LocalFuture, Object,
    Result, Value, assembly::AssemblyDefinition,
};
use std::collections::{BTreeMap, BTreeSet};

/// 每个节点都持有自己的编译工厂代次；移除发现入口不改变已准备的子图
#[derive(Clone)]
pub struct PreparedGraph {
    definition: AssemblyDefinition,
    inputs: Value,
    compiled: crate::language::Compiled,
    children: Vec<PreparedGraph>,
}

impl Application {
    /// 校验整棵树后才开始Backend编译；无实例激活，也不写入应用目录
    pub async fn prepare_assembly(
        &self,
        definition: AssemblyDefinition,
        inputs: Value,
    ) -> Result<PreparedGraph> {
        definition.validate(&inputs)?;
        check_tree_contracts(&definition, &mut BTreeMap::new())?;
        prepare_node(self, definition, inputs).await
    }
}

fn prepare_node(
    app: &Application,
    definition: AssemblyDefinition,
    inputs: Value,
) -> LocalFuture<Result<PreparedGraph>> {
    let app = app.clone();
    Box::pin(async move {
        let compiled = app
            .prepare_language(
                &definition.factory.backend,
                definition.factory.version,
                definition.request(),
            )
            .await?;
        let mut children = Vec::new();
        for child in &definition.children {
            children.push(
                prepare_node(
                    &app,
                    *child.definition.clone(),
                    child.inputs.clone(),
                )
                .await?,
            );
        }
        Ok(PreparedGraph {
            definition,
            inputs,
            compiled,
            children,
        })
    })
}

impl PreparedGraph {
    /// 借用准备时冻结的全树定义；不暴露编译工厂内部状态
    pub fn definition(&self) -> &AssemblyDefinition {
        &self.definition
    }

    /// 挂载者须等待完整所有权树，不以根接口出现冒充后代初始化成功
    pub async fn wait_ready(
        &self,
        app: &Application,
        root: composition_core::FiberId,
    ) -> Result<()> {
        wait_graph(app, root, self.node_count()).await
    }

    /// 确认整棵所有权子树就绪；不使用会被代码租约长期钉住的全局settle
    pub async fn install_in(
        &self,
        app: &Application,
        parent: &GuestContext,
        interfaces: Interfaces,
    ) -> Result<crate::InstalledComponent> {
        let prepared = self.assembly(app, interfaces)?;
        let installed = app.install_prepared_in(parent, prepared).await?;
        let mut guard = InstallGuard {
            runtime: app.runtime(),
            root: Some(installed.component),
        };
        if let Err(error) =
            wait_graph(app, installed.component, self.node_count()).await
        {
            installed.retire().await?;
            guard.root = None;
            return Err(error);
        }
        guard.root = None;
        Ok(installed)
    }

    fn node_count(&self) -> usize {
        1 + self.children.iter().map(Self::node_count).sum::<usize>()
    }

    /// 与Rust derive共用PreparedAssembly挂载路径；元数据声明不代表服务已发布
    pub fn assembly(
        &self,
        app: &Application,
        interfaces: Interfaces,
    ) -> Result<PreparedAssembly> {
        self.register_contracts(&interfaces)?;
        self.node_assembly(app, interfaces)
    }

    /// 在复制主体目录之前向应用唯一目录登记整树契约，保证后代服务槽身份一致
    pub fn register_contracts(&self, interfaces: &Interfaces) -> Result<()> {
        let mut contracts = BTreeMap::new();
        check_tree_contracts(&self.definition, &mut contracts)?;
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

    fn node_assembly(
        &self,
        app: &Application,
        interfaces: Interfaces,
    ) -> Result<PreparedAssembly> {
        let children = self
            .children
            .iter()
            .map(|child| {
                child
                    .node_assembly(app, interfaces.clone())?
                    .component(app.executor(), interfaces.clone())
            })
            .collect::<Result<Vec<_>>>()?;
        let names = self
            .definition
            .requires
            .iter()
            .map(|dependency| &dependency.target)
            .chain(&self.definition.provides)
            .map(|contract| contract.interface.key())
            .collect::<Vec<_>>();
        let directory = interfaces.restricted(&names)?;
        let endpoint = self.compiled.endpoint_with_inputs(
            app,
            directory,
            self.inputs.clone(),
        )?;
        let expected = self
            .definition
            .provides
            .iter()
            .map(|contract| (contract.interface.key(), contract.fingerprint()))
            .map(|(name, fingerprint)| fingerprint.map(|value| (name, value)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        let endpoint = checked_endpoint(app, endpoint, expected)?;
        PreparedAssembly::native(
            self.definition.component_definition(),
            &interfaces,
            move |owner, _| {
                let children = children.clone();
                let endpoint = endpoint.clone();
                Box::pin(activate_node(owner, children, endpoint))
            },
        )
    }
}

struct InstallGuard {
    runtime: composition_core::Runtime,
    root: Option<composition_core::FiberId>,
}
impl Drop for InstallGuard {
    fn drop(&mut self) {
        if let Some(root) = self.root {
            let _ = self.runtime.request_dispose(root);
        }
    }
}

pub(crate) async fn wait_graph(
    app: &Application,
    root: composition_core::FiberId,
    expected_nodes: usize,
) -> Result<()> {
    let mut changes = app.runtime().subscribe_lifecycle();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let snapshot = app.status().await?;
            if graph_ready(&snapshot, root, expected_nodes)? {
                return Ok(());
            }
            changes.changed().await.map_err(|_| {
                Error::Core(composition_core::Error::RuntimeClosed)
            })?;
        }
    })
    .await
    .map_err(|_| Error::InvalidDefinition("装配子图未全部就绪".into()))?
}

fn graph_ready(
    snapshot: &composition_core::Snapshot,
    root: composition_core::FiberId,
    expected_nodes: usize,
) -> Result<bool> {
    let owned = owned_nodes(snapshot, root);
    let mut active = 0;
    for status in snapshot
        .fibers
        .iter()
        .filter(|status| owned.contains(&status.id))
    {
        match status.state {
            composition_core::FiberState::Failed
            | composition_core::FiberState::Faulted => {
                return Err(Error::Core(
                    status.error.as_deref().cloned().unwrap_or_else(|| {
                        composition_core::Error::ActivationFailed(
                            status.name.clone(),
                        )
                    }),
                ));
            }
            composition_core::FiberState::Active if !status.retired => {
                active += 1
            }
            _ => return Ok(false),
        }
    }
    Ok(active >= expected_nodes)
}

fn owned_nodes(
    snapshot: &composition_core::Snapshot,
    root: composition_core::FiberId,
) -> BTreeSet<composition_core::FiberId> {
    let mut owned = BTreeSet::from([root]);
    loop {
        let previous = owned.len();
        for status in &snapshot.fibers {
            if status.parent.is_some_and(|parent| owned.contains(&parent)) {
                owned.insert(status.id);
            }
        }
        if owned.len() == previous {
            break;
        }
    }
    owned
}

/// spawn产生真实core所有权回执；任一后续阶段失败仍由内核逆序退役已接受子组件
async fn activate_node(
    owner: GuestContext,
    children: Vec<composition_core::Component>,
    endpoint: Endpoint,
) -> Result<Effect> {
    for child in children {
        owner.spawn(child, owner.view()).await?;
    }
    let output = owner.invoke(endpoint, Value::Null).await?;
    Ok(Effect::read(output))
}

/// 每个Continue都由core单独推进，绝不在工厂内部循环；最终发布集合必须精确一致
fn checked_endpoint(
    app: &Application,
    endpoint: Endpoint,
    expected: BTreeMap<String, String>,
) -> Result<Endpoint> {
    let app = app.clone();
    app.executor().endpoint(move |owner, input| {
        let (app, endpoint, expected) =
            (app.clone(), endpoint.clone(), expected.clone());
        Box::pin(async move {
            let output = owner.invoke(endpoint, input).await?;
            process_stage(&app, owner, output, expected).await
        })
    })
}

async fn process_stage(
    app: &Application,
    owner: GuestContext,
    output: Value,
    expected: BTreeMap<String, String>,
) -> Result<Effect> {
    if let Value::Variant {
        type_name,
        case,
        value,
    } = output
    {
        return next_stage(app, type_name, case, *value, expected)
            .map(Effect::read);
    }
    let objects = exports(output)?;
    check_exports(&objects, &expected)?;
    for object in objects {
        owner.provide_object(&app.executor(), object).await?;
    }
    Ok(Effect::read(Value::Null))
}

fn next_stage(
    app: &Application,
    type_name: String,
    case: String,
    value: Value,
    expected: BTreeMap<String, String>,
) -> Result<Value> {
    if type_name != "composition.activation" || case != "continue" {
        return Err(Error::InvalidDefinition("未知装配激活分支".into()));
    }
    let Value::Handle(next) = value else {
        return Err(Error::ValueType("装配continuation"));
    };
    Ok(Value::Variant {
        type_name,
        case,
        value: Box::new(Value::Handle(checked_endpoint(app, next, expected)?)),
    })
}

fn exports(output: Value) -> Result<Vec<Object>> {
    match output {
        Value::Null => Ok(Vec::new()),
        Value::Object(object) => Ok(vec![object]),
        Value::List(values) => values
            .into_iter()
            .map(|value| match value {
                Value::Object(object) => Ok(object),
                _ => Err(Error::ValueType("装配导出对象")),
            })
            .collect(),
        _ => Err(Error::ValueType("装配导出对象集合")),
    }
}

fn check_exports(
    objects: &[Object],
    expected: &BTreeMap<String, String>,
) -> Result<()> {
    let actual = objects
        .iter()
        .map(|object| object.contract().interface.key())
        .collect::<BTreeSet<_>>();
    if actual != expected.keys().cloned().collect()
        || objects.len() != expected.len()
    {
        return Err(Error::InvalidDefinition(
            "装配发布集合与声明不一致".into(),
        ));
    }
    for object in objects {
        let name = object.contract().interface.key();
        if object.fingerprint() != expected[&name] {
            return Err(Error::ContractMismatch(name));
        }
    }
    Ok(())
}

fn check_tree_contracts(
    definition: &AssemblyDefinition,
    contracts: &mut BTreeMap<String, composition_compat::Contract>,
) -> Result<()> {
    for contract in definition
        .requires
        .iter()
        .map(|dependency| &dependency.target)
        .chain(&definition.provides)
    {
        let name = contract.interface.key();
        if let Some(previous) = contracts.get(&name)
            && previous.fingerprint()? != contract.fingerprint()?
        {
            return Err(Error::ContractMismatch(name));
        }
        contracts.insert(name, contract.clone());
    }
    for child in &definition.children {
        check_tree_contracts(&child.definition, contracts)?;
    }
    Ok(())
}
