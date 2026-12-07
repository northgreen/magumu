//! 精确代次目录；锁后复核、调用与结果校验均保留在受管执行边缘。
use super::{ToolContext, schema};
use crate::capabilities::{
    AuthorizationClient, Capabilities, Catalog, Executor, Invocation,
};
use crate::workspace::{WorkspaceClient, WorkspaceLeaseClient};
use crate::{Error, Result, ToolOutput, ToolSpec};
use composition_compat::{LocalFuture, portable::CallContext};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::{Rc, Weak},
};
use tokio_util::sync::CancellationToken;

/// 原生实现位于服务对象内部，外部调用只取得Executor。
pub trait Tool {
    /// 返回前排空已接受副作用，可能写入的失败须返回PartialEffects。
    fn execute(
        &self,
        context: ToolContext,
        arguments: serde_json::Value,
    ) -> LocalFuture<Result<ToolOutput>>;
}
struct Entry {
    spec: ToolSpec,
    implementation: Rc<dyn Tool>,
    verified_read: bool,
}
/// 持有工具实现与精确注册代次的本地目录，克隆共享同一登记表。
/// 宿主分别发布发现与执行能力；注册回执控制各自登记的生命周期。
#[derive(Clone, Default)]
pub struct Directory {
    entries: Rc<RefCell<BTreeMap<String, Entry>>>,
}

/// 回执drop仅撤销自身代次；已接受调用继续履行回收责任。
pub struct Registration {
    entries: Weak<RefCell<BTreeMap<String, Entry>>>,
    name: String,
    generation: u64,
}
impl Registration {
    /// 返回本回执绑定的注册代次，用于冻结声明并识别后续替换。
    pub fn generation(&self) -> u64 {
        self.generation
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        let Some(entries) = self.entries.upgrade() else {
            return;
        };
        let mut entries = entries.borrow_mut();
        if entries
            .get(&self.name)
            .is_some_and(|entry| entry.spec.generation == self.generation)
        {
            entries.remove(&self.name);
        }
    }
}
impl Directory {
    /// 注册只校验声明并分配代次，执行需单独授予能力。
    pub fn register(
        &self,
        mut spec: ToolSpec,
        implementation: impl Tool + 'static,
    ) -> Result<Registration> {
        validate_spec(&spec)?;
        let mut entries = self.entries.borrow_mut();
        if entries.contains_key(&spec.name) {
            return Err(Error::Configuration("duplicate tool".into()));
        }
        static NEXT: AtomicU64 = AtomicU64::new(1);
        spec.generation = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
                id.checked_add(1)
            })
            .map_err(|_| Error::Configuration("工具generation耗尽".into()))?;
        let registration = Registration {
            entries: Rc::downgrade(&self.entries),
            name: spec.name.clone(),
            generation: spec.generation,
        };
        entries.insert(
            spec.name.clone(),
            Entry {
                spec,
                implementation: Rc::new(implementation),
                verified_read: false,
            },
        );
        Ok(registration)
    }
    /// 返回按名称排序的声明快照，包含当前代次；快照仅用于发现。
    pub fn snapshot(&self) -> Vec<ToolSpec> {
        self.entries
            .borrow()
            .values()
            .map(|entry| entry.spec.clone())
            .collect()
    }
    /// 外围策略仅信任宿主内置读取实现的精确声明和代次。
    pub fn verified_read(&self, spec: &ToolSpec) -> bool {
        self.entries
            .borrow()
            .get(&spec.name)
            .is_some_and(|entry| entry.verified_read && entry.spec == *spec)
    }
    /// 仅核对注册存在性，实时权限复核仍沿外围Authorization。
    pub fn available(&self, spec: &ToolSpec) -> bool {
        self.entries
            .borrow()
            .get(&spec.name)
            .is_some_and(|entry| entry.spec.generation == spec.generation)
    }
    pub(super) fn mark_builtin_read(&self, name: &str) {
        if let Some(entry) = self.entries.borrow_mut().get_mut(name) {
            entry.verified_read =
                entry.spec.permission == crate::Permission::Read;
        }
    }
    /// 发现能力与执行能力分别发布和授权。
    pub fn catalog(&self) -> Catalog {
        let directory = self.clone();
        Catalog(Rc::new(move |_, ()| {
            let snapshot = directory.snapshot();
            Box::pin(async move { Ok(Ok(snapshot)) })
        }))
    }
    /// 构造受管执行能力，调用时检查精确代次、输入与输出 Schema。
    /// 工作区加锁后复核授权，取消时等待工具和订阅排空再释放调用责任。
    pub fn executor(&self) -> Executor {
        let directory = self.clone();
        Executor(Rc::new(move |ctx, (invocation, capabilities)| {
            let directory = directory.clone();
            Box::pin(async move {
                Ok(directory.execute(ctx, invocation, capabilities).await)
            })
        }))
    }
    fn entry(
        &self,
        invocation: &Invocation,
    ) -> Result<(ToolSpec, Rc<dyn Tool>)> {
        self.entries
            .borrow()
            .get(&invocation.name)
            .filter(|entry| entry.spec.generation == invocation.generation)
            .map(|entry| (entry.spec.clone(), entry.implementation.clone()))
            .ok_or_else(|| Error::ToolUnavailable(invocation.name.clone()))
    }
    async fn execute(
        &self,
        caller: CallContext,
        invocation: Invocation,
        capabilities: Capabilities,
    ) -> Result<ToolOutput> {
        let (spec, _) = self.entry(&invocation)?;
        let args = invocation
            .arguments
            .clone()
            .into_json()
            .map_err(|error| Error::InvalidArguments(error.to_string()))?;
        schema::validate(&spec.input, &args)?;
        let workspace = WorkspaceClient::new(
            capabilities.workspace.object.clone(),
            caller.clone(),
        )?;
        let lease = workspace.acquire(capabilities.control.clone()).await??;
        let lease = WorkspaceLeaseClient::new(lease.object, caller.clone())?;
        let result = self
            .execute_locked(caller, invocation, capabilities, &workspace, args)
            .await;
        let released = lease.release().await.map_err(Error::from);
        let output = result?;
        released?;
        let machine_value = output
            .value
            .clone()
            .into_json()
            .map_err(|error| Error::InvalidOutput(error.to_string()))?;
        schema::validate(&spec.output, &machine_value)
            .map_err(|error| Error::InvalidOutput(error.to_string()))?;
        crate::attachments::validate_blocks(&output.content)
            .map_err(|error| Error::InvalidOutput(error.to_string()))?;
        Ok(output)
    }
    async fn execute_locked(
        &self,
        caller: CallContext,
        invocation: Invocation,
        capabilities: Capabilities,
        workspace: &WorkspaceClient,
        args: serde_json::Value,
    ) -> Result<ToolOutput> {
        self.entry(&invocation)?;
        AuthorizationClient::new(
            capabilities.authorization.object.clone(),
            caller.clone(),
        )?
        .check(invocation.clone())
        .await??;
        // 授权可能等待Actor，返回后再次核对注册代次。
        let (_, implementation) = self.entry(&invocation)?;
        let root: std::path::PathBuf = workspace.root().await??.try_into()?;
        if capabilities.control.status(&caller).await?
            == magumu_agent::ControlState::Cancel
        {
            return Err(Error::Cancelled);
        }
        let subscription = capabilities.control.subscribe(&caller).await?;
        let cancel = CancellationToken::new();
        let context = ToolContext {
            invocation,
            capabilities,
            caller,
            workspace: root,
            cancel: cancel.clone(),
        };
        let operation = implementation.execute(context, args);
        tokio::pin!(operation);
        let waiting = subscription.wait();
        tokio::pin!(waiting);
        let mut observed = false;
        let result = tokio::select! {
            biased;
            observation = &mut waiting => {
                observed = true;
                cancel.cancel();
                let drained = operation.await;
                match observation {
                    Ok(true) => drained.and(Err(Error::Cancelled)),
                    Ok(false) => drained,
                    Err(error) => drained.and(Err(error.into())),
                }
            }
            result = &mut operation => result,
        };
        let released = subscription.release().await.map_err(Error::from);
        let drained = if observed {
            Ok(())
        } else {
            waiting.await.map(|_| ()).map_err(Error::from)
        };
        let output = result?;
        released?;
        drained?;
        Ok(output)
    }
}
fn validate_spec(spec: &ToolSpec) -> Result<()> {
    if spec.name.starts_with("agent.")
        || spec.name.starts_with("component.")
        || spec.name.starts_with("tools.")
        || matches!(
            spec.name.as_str(),
            "history.read"
                | "ctx_reduce"
                | "ctx_expand"
                | "ctx_search"
                | "ctx_memory"
                | "ctx_note"
        )
    {
        return Err(Error::Configuration(
            "reserved host tool namespace".into(),
        ));
    }
    if spec.name.is_empty()
        || spec.name.len() > 31
        || !spec
            .name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    {
        return Err(Error::Configuration("invalid tool name".into()));
    }
    schema::check_schema(&spec.input)?;
    schema::check_schema(&spec.output)?;
    if let Some(rules) = &spec.default_policy
        && rules.iter().any(|rule| rule.tool != spec.name)
    {
        return Err(Error::Configuration(
            "default policy tool mismatch".into(),
        ));
    }
    Ok(())
}
