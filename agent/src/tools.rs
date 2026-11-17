use crate::{Error, Id, LocalFuture, Permission, Result, ToolSpec};
mod builtin;
use builtin::Builtin;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::PathBuf,
    rc::{Rc, Weak},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct ToolContext {
    pub agent: Id,
    pub task: Id,
    pub run: Id,
    pub workspace: PathBuf,
    pub cancel: CancellationToken,
    pub progress: mpsc::Sender<String>,
}
pub trait Tool {
    fn execute(&self, context: ToolContext, args: Value) -> LocalFuture<Result<Value>>;
}
struct Entry {
    spec: ToolSpec,
    implementation: Option<Rc<dyn Tool>>,
    component: Rc<tokio::sync::Mutex<Option<composition_host::Service>>>,
}
#[derive(Default)]
struct Registry {
    next: u64,
    entries: BTreeMap<String, Entry>,
    retired: Vec<composition_host::Service>,
}
#[derive(Clone, Default)]
pub struct Tools {
    registry: Rc<RefCell<Registry>>,
    application: Rc<RefCell<Option<crate::Application>>>,
}
pub struct Registration {
    registry: Weak<RefCell<Registry>>,
    name: String,
    generation: u64,
}
impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(registry) = self.registry.upgrade() {
            let mut registry = registry.borrow_mut();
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
    /// 已加载的语言无关工具服务复用同一校验、授权和生命周期链
    pub fn register_service(&self, spec: ToolSpec, interface: &str) -> Result<Registration> {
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
            return Err(Error::Configuration("工具目录已绑定其他应用宿主".into()));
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
    pub(crate) async fn ready(&self) -> Result<()> {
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
    async fn ensure(&self, spec: &ToolSpec) -> Result<crate::components::tool::BoundTool> {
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
        if installed.is_none() {
            let implementation = self
                .registry
                .borrow()
                .entries
                .get(&spec.name)
                .and_then(|entry| entry.implementation.clone())
                .ok_or_else(|| Error::ToolUnavailable(spec.name.clone()))?;
            let service =
                crate::components::tool::install(&application, spec, implementation).await?;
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
    pub fn register(
        &self,
        mut spec: ToolSpec,
        implementation: impl Tool + 'static,
    ) -> Result<Registration> {
        if spec.name.starts_with("agent.")
            || spec.name.starts_with("component.")
            || spec.name == "history.read"
        {
            return Err(Error::Configuration("reserved host tool namespace".into()));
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
        let mut registry = self.registry.borrow_mut();
        if registry.entries.contains_key(&spec.name) {
            return Err(Error::Configuration("duplicate tool".into()));
        }
        registry.next += 1;
        spec.generation = registry.next;
        let name = spec.name.clone();
        let generation = spec.generation;
        registry.entries.insert(
            name.clone(),
            Entry {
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
    pub fn snapshot(&self) -> Vec<ToolSpec> {
        self.registry
            .borrow()
            .entries
            .values()
            .map(|e| e.spec.clone())
            .collect()
    }
    pub fn available(&self, spec: &ToolSpec) -> bool {
        self.registry
            .borrow()
            .entries
            .get(&spec.name)
            .is_some_and(|e| e.spec.generation == spec.generation)
    }
    pub async fn execute(
        &self,
        spec: &ToolSpec,
        context: ToolContext,
        args: Value,
    ) -> Result<Value> {
        self.execute_checked(spec, context, args, || Box::pin(async { Ok(()) }))
            .await
    }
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
        crate::schema::validate(&spec.input, &args)?;
        {
            let registry = self.registry.borrow();
            let entry = registry
                .entries
                .get(&spec.name)
                .filter(|e| e.spec.generation == spec.generation)
                .ok_or_else(|| Error::ToolUnavailable(spec.name.clone()))?;
            let _ = entry;
        }
        if context.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if !self.available(spec) {
            return Err(Error::ToolUnavailable(spec.name.clone()));
        }
        let service = self.ensure(spec).await?;
        let registry = self.clone();
        let current = spec.clone();
        let output = crate::components::tool::execute(&service, context, args, move || {
            Box::pin(async move {
                if !registry.available(&current) {
                    return Err(Error::ToolUnavailable(current.name));
                }
                check().await
            })
        })
        .await?;
        crate::schema::validate(&spec.output, &output)
            .map_err(|e| Error::InvalidOutput(e.to_string()))?;
        Ok(output)
    }
    pub fn builtins(&self) -> Result<Vec<Registration>> {
        let mut registrations = Vec::new();
        for (name, description, input, permission) in [
            (
                "fs.read",
                "Read a UTF-8 file",
                json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}),
                Permission::Read,
            ),
            (
                "fs.list",
                "List directory entries",
                json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}),
                Permission::Read,
            ),
            (
                "fs.search",
                "Search UTF-8 files by literal text",
                json!({"type":"object","properties":{"path":{"type":"string"},"query":{"type":"string","minLength":1}},"required":["path","query"],"additionalProperties":false}),
                Permission::Read,
            ),
            (
                "fs.patch",
                "Replace exact expected file contents",
                json!({"type":"object","properties":{"path":{"type":"string"},"expected":{"type":"string"},"replacement":{"type":"string"}},"required":["path","expected","replacement"],"additionalProperties":false}),
                Permission::Write,
            ),
            (
                "process.exec",
                "Run an explicit program and argument array; no implicit shell",
                json!({"type":"object","properties":{"program":{"type":"string","minLength":1},"args":{"type":"array","items":{"type":"string"}}},"required":["program","args"],"additionalProperties":false}),
                Permission::Execute,
            ),
        ] {
            registrations.push(self.register(
                ToolSpec {
                    name: name.into(),
                    description: description.into(),
                    input,
                    output: json!({"type":"object"}),
                    generation: 0,
                    permission,
                    parallel: name != "fs.patch" && name != "process.exec",
                },
                Builtin(name),
            )?);
        }
        Ok(registrations)
    }
}
struct ServiceTool {
    application: crate::Application,
    interface: String,
}
impl Tool for ServiceTool {
    fn execute(&self, context: ToolContext, args: Value) -> LocalFuture<Result<Value>> {
        let bound = crate::components::tool::BoundTool {
            application: self.application.clone(),
            interface: self.interface.clone(),
            serial: false,
        };
        Box::pin(async move {
            crate::components::tool::execute(&bound, context, args, || Box::pin(async { Ok(()) }))
                .await
        })
    }
}
