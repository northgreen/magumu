//! 已授予根的路径合同；原生路径统一使用compat::path。
use crate::Result as ToolResult;
use crate::capabilities::Handler;
use composition_compat::portable::{CallContext, ServiceRef};
use composition_compat::{ComponentValue, PortableValue, Result};
use composition_compat::{component_interface, path::PathValue};
use magumu_agent::Control;

/// 文件访问稳定错误分类。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    ComponentValue,
    PortableValue,
)]
#[component_value(name = "agent.file_failure", version = 1)]
pub enum FileFailure {
    /// 空路径、NUL或当前平台无法解释的前缀。
    InvalidPath,
    /// 路径超出工作区。
    OutsideWorkspace,
    /// 目标或父目录缺失。
    Missing,
    /// 系统拒绝访问。
    Permission,
    /// 目标是目录、FIFO或设备等特殊文件。
    NotRegular,
}

/// 根绑定工作区能力，根在宿主装配时确定。
pub struct Workspace {
    /// 路径解析回调。
    pub resolve: Handler<(String, bool), PathValue>,
    /// 根查询回调。
    pub root: Handler<(), PathValue>,
    /// 互斥租约由已接受调用作用域拥有。
    pub acquire: Handler<Control, ServiceRef<WorkspaceLease>>,
}
#[component_interface(
    namespace = "tools",
    name = "workspace",
    version = 1,
    portable
)]
impl Workspace {
    /// 获取已规范化的可信根。
    pub async fn root(
        &self,
        ctx: CallContext,
    ) -> Result<ToolResult<PathValue>> {
        (self.root)(ctx, ()).await
    }
    /// 绝对和相对路径沿同一根解析，create仅允许末段缺失。
    pub async fn resolve(
        &self,
        ctx: CallContext,
        path: String,
        create: bool,
    ) -> Result<ToolResult<PathValue>> {
        (self.resolve)(ctx, (path, create)).await
    }
    /// 等待根互斥锁，锁成功后调用方才进入实时授权。
    pub async fn acquire(
        &self,
        ctx: CallContext,
        control: Control,
    ) -> Result<ToolResult<ServiceRef<WorkspaceLease>>> {
        (self.acquire)(ctx, control).await
    }
}

/// 显式释放或作用域销毁均释放底层锁。
pub struct WorkspaceLease(pub std::rc::Rc<dyn Fn() -> Result<()>>);
#[component_interface(
    namespace = "tools",
    name = "workspace_lease",
    version = 1,
    portable
)]
impl WorkspaceLease {
    /// 幂等释放当前互斥租约。
    pub fn release(&self) -> Result<()> {
        (self.0)()
    }
}
