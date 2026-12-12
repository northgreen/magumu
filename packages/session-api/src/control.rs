//! Typed session control contracts and trusted caller client.
use crate::{
    Command, ContextInspection, ContextInspectionRequest, ContextTool, Event,
    Id, Result, RuntimeOverview, Snapshot,
};
use composition_compat::{
    Contract, GuestContext, ObjectRef, TypedEffect, component_interface,
};
use futures_util::future::LocalBoxFuture;
use std::rc::Rc;
use tokio::sync::broadcast;

/// Stable session management interface identity.
pub const INTERFACE: &str = "agent.coordinator/v6";

/// Contract published by the managed session service.
pub fn contract() -> Contract {
    CoordinatorService::contract()
}

/// Host implementation of the managed coordinator contract.
/// Implementations retain runtime channels, authority and executor ownership.
pub trait CoordinatorBackend {
    /// Refresh the capability catalog before reading a snapshot.
    fn prepare_snapshot_read(&self) -> LocalBoxFuture<'_, Result<()>>;
    /// Admit a model request against the live run budget.
    fn admit_model(
        &self,
        run: Id,
        input: u64,
        output: Option<usize>,
        retry: bool,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Option<usize>>>>;
    /// Apply a command and await its checkpoint acknowledgement.
    fn command(&self, command: Command) -> LocalBoxFuture<'_, Result<Id>>;
    /// Read the current memory snapshot and catalog.
    fn snapshot(&self) -> LocalBoxFuture<'_, Result<Snapshot>>;
    /// 读取当前内存事件水位与固定标量计数。
    fn overview(&self) -> LocalBoxFuture<'_, Result<RuntimeOverview>>;
    /// Export an independently scoped event cursor.
    fn subscribe(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<TypedEffect<ObjectRef<EventStream>>>;
}

/// Callable delegate exported by the runtime through core.
pub struct CoordinatorService {
    backend: Rc<dyn CoordinatorBackend>,
}
impl CoordinatorService {
    /// Bind a runtime-owned implementation.
    pub fn new(backend: Rc<dyn CoordinatorBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(namespace = "agent", name = "coordinator", version = 6)]
impl CoordinatorService {
    /// Refresh the managed read catalog.
    pub async fn prepare_snapshot_read(
        &self,
    ) -> composition_compat::Result<Result<()>> {
        Ok(self.backend.prepare_snapshot_read().await)
    }
    /// Apply live run admission and budget checks.
    pub async fn admit_model(
        &self,
        run: Id,
        input: u64,
        output: Option<usize>,
        retry: bool,
    ) -> composition_compat::Result<Result<Option<usize>>> {
        self.backend.admit_model(run, input, output, retry).await
    }
    /// Submit a trusted command, preserving typed business failures.
    pub async fn command(
        &self,
        command: Command,
    ) -> composition_compat::Result<Result<Id>> {
        Ok(self.backend.command(command).await)
    }
    /// Read current memory facts and component diagnostics.
    pub async fn snapshot(
        &self,
    ) -> composition_compat::Result<Result<Snapshot>> {
        Ok(self.backend.snapshot().await)
    }
    /// 读取有界运行概览，正文与工具目录保留在各自权威中。
    pub async fn overview(
        &self,
    ) -> composition_compat::Result<Result<RuntimeOverview>> {
        Ok(self.backend.overview().await)
    }
    /// Create a caller-scoped event subscription with reversible cleanup.
    pub fn subscribe(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<TypedEffect<ObjectRef<EventStream>>> {
        self.backend.subscribe(caller)
    }
}

/// Runtime-owned cursor and cancellation implementation.
pub trait EventBackend {
    /// Cancel pending reads without stopping the session.
    fn close(&self) -> composition_compat::Result<()>;
    /// Read the next event, preserving cancellation and resynchronization errors.
    fn next(&self) -> LocalBoxFuture<'_, Result<Event>>;
}

/// Managed event cursor exposed to session consumers.
pub struct EventStream {
    backend: Rc<dyn EventBackend>,
}
impl EventStream {
    /// Bind a runtime cursor.
    pub fn new(backend: Rc<dyn EventBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(namespace = "agent", name = "events", version = 2)]
impl EventStream {
    /// Wake pending readers; repeated closure is safe.
    pub fn close(&self) -> composition_compat::Result<()> {
        self.backend.close()
    }
    /// Wait for an event or a typed stream failure.
    pub async fn next(&self) -> composition_compat::Result<Result<Event>> {
        Ok(self.backend.next().await)
    }
}

/// Trusted session operations implemented by a managed runtime handle.
/// This object carries no actor channel, directory or registration authority.
pub trait ClientBackend {
    /// 同一宿主组合根。
    fn application(&self) -> crate::Application;
    /// Submit a command through the managed coordinator.
    fn command(&self, command: Command) -> LocalBoxFuture<'_, Result<Id>>;
    /// Read the managed memory snapshot.
    fn snapshot(&self) -> LocalBoxFuture<'_, Result<Snapshot>>;
    /// 经受管协调器读取有界运行概览。
    fn overview(&self) -> LocalBoxFuture<'_, Result<RuntimeOverview>>;
    /// Read checkpoint-confirmed facts.
    fn durable_snapshot(&self) -> LocalBoxFuture<'_, Result<Snapshot>>;
    /// Observe bounded ordered session events.
    fn subscribe(&self) -> broadcast::Receiver<Event>;
    /// Inspect a context candidate without creating a run.
    fn inspect_context(
        &self,
        input: ContextInspectionRequest,
    ) -> LocalBoxFuture<'_, Result<ContextInspection>>;
    /// Execute a trusted context tool using its existing argument schema.
    fn context_tool(
        &self,
        agent: Id,
        tool: ContextTool,
        arguments: serde_json::Value,
    ) -> LocalBoxFuture<'_, Result<serde_json::Value>>;
    /// Wait for managed service initialization.
    fn wait_ready(&self) -> LocalBoxFuture<'_, Result<()>>;
    /// Observe the original actor completion result.
    fn shutdown_result(&self) -> Option<Result<()>>;
    /// Drain accepted work and release this session.
    fn shutdown(&self) -> LocalBoxFuture<'_, Result<()>>;
}

/// Cloneable trusted session client for UI and protocol adapters.
#[derive(Clone)]
pub struct Client {
    backend: Rc<dyn ClientBackend>,
}
impl Client {
    /// 返回后端原有的宿主实例。
    pub fn application(&self) -> crate::Application {
        self.backend.application()
    }
    /// Wrap a host-owned backend that routes operations through managed services.
    pub fn new(backend: Rc<dyn ClientBackend>) -> Self {
        Self { backend }
    }
    /// Submit a command and await checkpoint confirmation.
    pub async fn command(&self, command: Command) -> Result<Id> {
        self.backend.command(command).await
    }
    /// Read current memory facts.
    pub async fn snapshot(&self) -> Result<Snapshot> {
        self.backend.snapshot().await
    }
    /// 读取当前内存事件水位与计数，成本与累计正文大小无关。
    pub async fn overview(&self) -> Result<RuntimeOverview> {
        self.backend.overview().await
    }
    /// Read checkpoint-confirmed facts.
    pub async fn durable_snapshot(&self) -> Result<Snapshot> {
        self.backend.durable_snapshot().await
    }
    /// Subscribe before reading a snapshot; lag requires resynchronization.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.backend.subscribe()
    }
    /// Inspect the next context candidate.
    pub async fn inspect_context(
        &self,
        input: ContextInspectionRequest,
    ) -> Result<ContextInspection> {
        self.backend.inspect_context(input).await
    }
    /// 查询当前 Agent 的工具与权限声明。
    pub async fn inspect_tools(
        &self,
        input: crate::tool_inspection::ToolInspectionRequest,
    ) -> Result<crate::tool_inspection::ToolInspection> {
        crate::components::tool_inspection::inspect(self, input).await
    }
    /// 查询当前角色、继承链、声明和合成来源。
    pub async fn inspect_roles(
        &self,
        input: crate::role_inspection::RoleInspectionRequest,
    ) -> Result<crate::role_inspection::RoleInspection> {
        crate::components::role_inspection::inspect(self, input).await
    }
    /// Execute a context tool under the current subject authority.
    pub async fn context_tool(
        &self,
        agent: Id,
        tool: ContextTool,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value> {
        self.backend.context_tool(agent, tool, arguments).await
    }
    /// Await service initialization.
    pub async fn wait_ready(&self) -> Result<()> {
        self.backend.wait_ready().await
    }
    /// Observe final drain status without requesting shutdown.
    pub fn shutdown_result(&self) -> Option<Result<()>> {
        self.backend.shutdown_result()
    }
    /// Stop accepting work and await resource cleanup.
    pub async fn shutdown(&self) -> Result<()> {
        self.backend.shutdown().await
    }
}
