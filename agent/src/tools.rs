//! 版本化工具目录与执行入口；注册回执撤销代次，调用经应用级作用域和锁
//!
//! Schema 在注册及调用边缘校验；模型可见快照不能替代锁后的实时授权
use crate::{Error, Id, LocalFuture, Permission, Result, ToolSpec};
mod builtin;
mod file_read;
mod file_read_index;
mod file_search;
use builtin::Builtin;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    rc::{Rc, Weak},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// 单次工具执行的不可变身份、可信根和调用级控制能力
#[derive(Clone)]
pub struct ToolContext {
    /// 当前真实会话轮次、显式 Task 或内部子域。
    pub subject: crate::ExecutionSubject,
    /// 执行 Agent ID
    pub agent: Id,
    /// 执行记录索引；是否为业务 Task 由 subject 判定。
    pub task: Id,
    /// 精确 Run ID，不使用 Agent.current 代替
    pub run: Id,
    /// 已授权并规范化的工作区根
    pub workspace: PathBuf,
    /// 本次调用的取消信号
    pub cancel: CancellationToken,
    /// 有界进度通道，正文不直接写终端
    pub progress: mpsc::Sender<String>,
}
/// 原生工具实现；参数和结果由目录边缘校验 Schema
pub trait Tool {
    /// 在 context 能力范围内执行 args，取消须合作式回收实际工作
    ///
    /// 失败应具备原子性；写入可能已发生时返回 PartialEffects，不能自动重试
    fn execute(
        &self,
        context: ToolContext,
        args: Value,
    ) -> LocalFuture<Result<Value>>;
    /// 类型化多模态结果；旧文字工具无需重写，不将图片伪装为文本
    fn execute_content(
        &self,
        context: ToolContext,
        args: Value,
    ) -> LocalFuture<Result<crate::ToolOutput>> {
        let execution = self.execute(context, args);
        Box::pin(async move { execution.await.map(Into::into) })
    }
}
struct Entry {
    verified_read: bool,
    spec: ToolSpec,
    implementation: Option<Rc<dyn Tool>>,
    component: Rc<tokio::sync::Mutex<Option<composition_host::Service>>>,
}
#[derive(Default)]
struct Registry {
    revoked: BTreeSet<u64>,
    entries: BTreeMap<String, Entry>,
    retired: Vec<composition_host::Service>,
}
/// LocalSet 内共享的工具目录；调用经应用级服务、授权及工作区锁
#[derive(Clone, Default)]
pub struct Tools {
    pub(crate) capabilities: Option<crate::capability::Directory>,
    registry: Rc<RefCell<Registry>>,
    application: Rc<RefCell<Option<crate::Application>>>,
}
/// 注册代次的所有权回执；drop 撤销该代次并请求退役，不撤销同名新注册
pub struct Registration {
    registry: Weak<RefCell<Registry>>,
    name: String,
    generation: u64,
}
impl Registration {
    /// 本回执独占的精确注册代次；同名替换后也保持原值。
    pub fn generation(&self) -> u64 {
        self.generation
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(registry) = self.registry.upgrade() {
            let mut registry = registry.borrow_mut();
            registry.revoked.insert(self.generation);
            if registry
                .entries
                .get(&self.name)
                .is_some_and(|e| e.spec.generation == self.generation)
                && let Some(entry) = registry.entries.remove(&self.name)
                && let Ok(mut component) = entry.component.try_lock()
                && let Some(service) = component.take()
            {
                let _ = service.request_retire();
                registry.retired.push(service);
            }
        }
    }
}
impl Tools {
    /// 复用 Coordinator 启动前装配的目录权威；须传入 install 的同一句柄。
    /// 扩展登记只产生候选，可信宿主批准和角色更新仍独立进行。
    pub fn with_capabilities(
        mut self,
        directory: crate::capability::Directory,
    ) -> Self {
        self.capabilities = Some(directory);
        self
    }
    /// 已加载的语言无关工具服务复用同一校验、授权和生命周期链
    pub fn register_service(
        &self,
        spec: ToolSpec,
        interface: &str,
    ) -> Result<Registration> {
        let application = self.host();
        let descriptor = application
            .interfaces()
            .describe(interface)
            .map_err(|error| Error::Configuration(error.to_string()))?;
        let mut expected = crate::components::tool::contract(&spec);
        expected.interface = descriptor.interface.clone();
        if expected
            .fingerprint()
            .map_err(|error| Error::Configuration(error.to_string()))?
            != descriptor
                .fingerprint()
                .map_err(|error| Error::Configuration(error.to_string()))?
        {
            return Err(Error::Configuration("外部工具服务契约不匹配".into()));
        }
        self.register(
            spec,
            ServiceTool {
                application,
                interface: interface.into(),
            },
        )
    }
    /// 将空目录绑定到已有应用，复用工具/工作区/配额的唯一权威
    pub fn in_application(application: crate::Application) -> Self {
        let tools = Self::default();
        *tools.application.borrow_mut() = Some(application);
        tools
    }
    pub(crate) fn attach(&self, application: crate::Application) -> Result<()> {
        let mut current = self.application.borrow_mut();
        if current
            .as_ref()
            .is_some_and(|host| !host.same_instance(&application))
        {
            return Err(Error::Configuration(
                "工具目录已绑定其他应用宿主".into(),
            ));
        }
        *current = Some(application);
        Ok(())
    }
    fn host(&self) -> crate::Application {
        self.application
            .borrow_mut()
            .get_or_insert_with(crate::Application::new)
            .clone()
    }
    /// 发布已注册工具的受管服务与目录，不执行工具；UI伴随组件可在首次调用前取得只读绑定
    pub async fn ready(&self) -> Result<()> {
        let retired = std::mem::take(&mut self.registry.borrow_mut().retired);
        let mut pending = vec![];
        for service in retired {
            if !service
                .try_reap()
                .await
                .map_err(|error| Error::Protocol(error.to_string()))?
            {
                pending.push(service);
            }
        }
        self.registry.borrow_mut().retired.extend(pending);
        for spec in self.snapshot() {
            self.ensure(&spec).await?;
        }
        Ok(())
    }
    async fn ensure(
        &self,
        spec: &ToolSpec,
    ) -> Result<crate::components::tool::BoundTool> {
        if !self.registry.borrow().entries.contains_key(&spec.name) {
            let application = self.host();
            let available = crate::components::catalog::snapshot(&application)
                .await?
                .into_iter()
                .any(|entry| &entry == spec);
            if !available {
                return Err(Error::ToolUnavailable(spec.name.clone()));
            }
            return Ok(crate::components::tool::BoundTool {
                application,
                interface: crate::components::tool::contract(spec)
                    .interface
                    .key(),
                serial: !spec.parallel,
            });
        }
        let component = self
            .registry
            .borrow()
            .entries
            .get(&spec.name)
            .filter(|entry| entry.spec.generation == spec.generation)
            .map(|entry| entry.component.clone())
            .ok_or_else(|| Error::ToolUnavailable(spec.name.clone()))?;
        let mut installed = component.lock().await;
        let application = self.host();
        application
            .start()
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        crate::components::workspace::install(&application).await?;
        crate::components::catalog::install(&application).await?;
        if installed.is_none() {
            let implementation = self
                .registry
                .borrow()
                .entries
                .get(&spec.name)
                .and_then(|entry| entry.implementation.clone())
                .ok_or_else(|| Error::ToolUnavailable(spec.name.clone()))?;
            let service = crate::components::tool::install(
                &application,
                spec,
                implementation,
            )
            .await?;
            if !self.available(spec) {
                service
                    .retire()
                    .await
                    .map_err(|error| Error::Protocol(error.to_string()))?;
                return Err(Error::ToolUnavailable(spec.name.clone()));
            }
            self.registry
                .borrow_mut()
                .entries
                .get_mut(&spec.name)
                .unwrap()
                .implementation = None;
            *installed = Some(service);
        }
        Ok(crate::components::tool::BoundTool {
            application,
            interface: installed.as_ref().unwrap().interface.clone(),
            serial: !spec.parallel,
        })
    }
    /// 校验 spec 并分配新 generation，返回必须保持存活的注册回执
    ///
    /// 重名、未知 Schema 约束或非法声明为 Configuration；此处不执行工具
    pub fn register(
        &self,
        mut spec: ToolSpec,
        implementation: impl Tool + 'static,
    ) -> Result<Registration> {
        validate_spec(&spec)?;
        let mut registry = self.registry.borrow_mut();
        if registry.entries.contains_key(&spec.name) {
            return Err(Error::Configuration("duplicate tool".into()));
        }
        static NEXT: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        spec.generation = NEXT
            .fetch_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |id| id.checked_add(1),
            )
            .map_err(|_| Error::Configuration("工具generation耗尽".into()))?;
        let name = spec.name.clone();
        let generation = spec.generation;
        registry.entries.insert(
            name.clone(),
            Entry {
                verified_read: false,
                spec,
                implementation: Some(Rc::new(implementation)),
                component: Rc::new(tokio::sync::Mutex::new(None)),
            },
        );
        Ok(Registration {
            registry: Rc::downgrade(&self.registry),
            name,
            generation,
        })
    }
    /// 复制本目录当前注册项；不是角色过滤后的模型工具列表
    pub fn snapshot(&self) -> Vec<ToolSpec> {
        self.registry
            .borrow()
            .entries
            .values()
            .map(|e| e.spec.clone())
            .collect()
    }
    /// 检查本地撤销代次及当前提供者存在性，不代替实时角色/lease 授权
    pub fn available(&self, spec: &ToolSpec) -> bool {
        if self.registry.borrow().revoked.contains(&spec.generation) {
            return false;
        }
        if let Some(entry) = self.registry.borrow().entries.get(&spec.name) {
            return entry.spec.generation == spec.generation;
        }
        self.application
            .borrow()
            .as_ref()
            .is_some_and(|application| {
                application
                    .interfaces()
                    .describe(
                        &crate::components::tool::contract(spec)
                            .interface
                            .key(),
                    )
                    .is_ok()
            })
    }
    /// 执行已由可信调用方授权的 spec；执行边缘仍检查代次及输入/输出 Schema
    ///
    /// 需要锁后实时复核权限的生产入口应使用 execute_checked
    pub async fn execute(
        &self,
        spec: &ToolSpec,
        context: ToolContext,
        args: Value,
    ) -> Result<Value> {
        self.execute_checked(spec, context, args, || Box::pin(async { Ok(()) }))
            .await
    }
    /// 在取得工作区锁后调用 check，再执行精确 generation 的工具
    ///
    /// args/结果错 Schema 为 InvalidArguments/InvalidOutput，撤销为 ToolUnavailable
    /// 调用取消仍等待服务作用域清理，保留明确业务错误及部分副作用报告
    pub async fn execute_checked<F>(
        &self,
        spec: &ToolSpec,
        context: ToolContext,
        args: Value,
        check: F,
    ) -> Result<Value>
    where
        F: FnOnce() -> LocalFuture<Result<()>> + 'static,
    {
        self.execute_content_checked(spec, context, args, check)
            .await
            .map(|output| output.value)
    }
    /// 保留图片载荷的生产执行入口；授权及Schema与纯文字入口一致
    pub async fn execute_content_checked<F>(
        &self,
        spec: &ToolSpec,
        context: ToolContext,
        args: Value,
        check: F,
    ) -> Result<crate::ToolOutput>
    where
        F: FnOnce() -> LocalFuture<Result<()>> + 'static,
    {
        crate::schema::validate(&spec.input, &args)?;
        if !self.available(spec) {
            return Err(Error::ToolUnavailable(spec.name.clone()));
        }
        if context.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let service = self.ensure(spec).await?;
        let registry = self.clone();
        let current = spec.clone();
        let output = crate::components::tool::execute(
            &service,
            context,
            args,
            move || {
                Box::pin(async move {
                    if !registry.available(&current) {
                        return Err(Error::ToolUnavailable(current.name));
                    }
                    check().await
                })
            },
        )
        .await?;
        crate::schema::validate(&spec.output, &output.value)
            .map_err(|e| Error::InvalidOutput(e.to_string()))?;
        Ok(output)
    }
    /// 注册内置文件和进程工具，返回整批回执；保留回执才保持注册有效
    pub fn builtins(&self) -> Result<Vec<Registration>> {
        self.builtins_with_attachments(crate::AttachmentStore::user()?)
    }
    /// 为内置read注入宿主附件根；所有工具仍使用同一目录与权限检查
    pub fn builtins_with_attachments(
        &self,
        store: crate::AttachmentStore,
    ) -> Result<Vec<Registration>> {
        let mut registrations = Vec::new();
        for (name, description, input, permission) in [
            (
                "fs.read",
                file_read::DESCRIPTION,
                file_read::schema(),
                Permission::Read,
            ),
            (
                "fs.list",
                "List directory entries",
                json!({
                    "type": "object",
                    "properties": {"path": {"type": "string"}},
                    "required": ["path"],
                    "additionalProperties": false
                }),
                Permission::Read,
            ),
            (
                "fs.search",
                file_search::DESCRIPTION,
                file_search::schema(),
                Permission::Read,
            ),
            (
                "fs.patch",
                "Replace exact expected file contents",
                json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "expected": {"type": "string"},
                        "replacement": {"type": "string"},
                    },
                    "required": ["path", "expected", "replacement"],
                    "additionalProperties": false,
                }),
                Permission::Write,
            ),
            (
                "process.exec",
                "Run an explicit program and argument array; no implicit shell",
                json!({
                    "type": "object",
                    "properties": {
                        "program": {"type": "string", "minLength": 1},
                        "args": {"type": "array", "items": {"type": "string"}},
                    },
                    "required": ["program", "args"],
                    "additionalProperties": false,
                }),
                Permission::Execute,
            ),
        ] {
            let registration = self.register(
                ToolSpec {
                    default_policy: None,
                    name: name.into(),
                    description: description.into(),
                    input,
                    output: json!({"type":"object"}),
                    generation: 0,
                    permission,
                    parallel: true,
                },
                Builtin(
                    name,
                    store.clone(),
                    self.application.clone(),
                    Rc::default(),
                ),
            )?;
            if let Some(entry) =
                self.registry.borrow_mut().entries.get_mut(name)
            {
                entry.verified_read = entry.spec.permission == Permission::Read;
            }
            registrations.push(registration);
        }
        Ok(registrations)
    }

    /// 核验当前注册代次来自宿主内置读取实现，扩展同名声明无此标记。
    pub(crate) fn verified_read(&self, spec: &ToolSpec) -> bool {
        self.registry
            .borrow()
            .entries
            .get(&spec.name)
            .is_some_and(|entry| entry.verified_read && entry.spec == *spec)
    }
}
pub(crate) fn validate_spec(spec: &ToolSpec) -> Result<()> {
    if let Some(rules) = &spec.default_policy {
        crate::permission::CompiledRules::compile(rules)?;
        if rules.iter().any(|rule| rule.tool != spec.name) {
            return Err(Error::Configuration(
                "工具默认策略须匹配自身工具名".into(),
            ));
        }
    }
    if spec.name.starts_with("agent.")
        || spec.name.starts_with("component.")
        || spec.name.starts_with("tools.")
        || spec.name == "history.read"
        || matches!(
            spec.name.as_str(),
            "ctx_reduce"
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
    crate::schema::check_schema(&spec.input)?;
    crate::schema::check_schema(&spec.output)?;
    if spec.name.is_empty()
        || spec.name.len() > 31
        || !spec
            .name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    {
        return Err(Error::Configuration("invalid tool name".into()));
    }
    Ok(())
}
struct ServiceTool {
    application: crate::Application,
    interface: String,
}
impl Tool for ServiceTool {
    fn execute(
        &self,
        context: ToolContext,
        args: Value,
    ) -> LocalFuture<Result<Value>> {
        let execution = self.execute_content(context, args);
        Box::pin(async move { execution.await.map(|output| output.value) })
    }
    fn execute_content(
        &self,
        context: ToolContext,
        args: Value,
    ) -> LocalFuture<Result<crate::ToolOutput>> {
        let bound = crate::components::tool::BoundTool {
            application: self.application.clone(),
            interface: self.interface.clone(),
            serial: false,
        };
        Box::pin(async move {
            crate::components::tool::execute(&bound, context, args, || {
                Box::pin(async { Ok(()) })
            })
            .await
        })
    }
}
