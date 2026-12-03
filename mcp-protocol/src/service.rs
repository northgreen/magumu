//! MCP 管理合同；仅拥有型 DTO 和可移植调用，无网络实现。
use composition_compat::portable::CallContext;
use composition_compat::{LocalFuture, component_interface};
use magumu_orchestration::{Result, ToolSpec};
use std::{collections::BTreeMap, rc::Rc};

/// 官方模块固定输入，DTO 名称和 Shape 由协议拥有。
#[derive(
    composition_compat::ComponentValue, composition_compat::PortableValue,
)]
#[component_value(name = "app.mcp.inputs", version = 1)]
pub struct Inputs {
    /// 已由可信 Reader 校验的严格配置数据。
    pub settings: composition_compat::Data,
    /// 唯一宿主指定的私有 OAuth 存储根。
    pub oauth_root: String,
}

/// 可信用户管理请求；数据不会自动获得模型工具权限。
#[derive(
    Clone, composition_compat::ComponentValue, composition_compat::PortableValue,
)]
#[component_value(name = "app.mcp_request", version = 1)]
pub enum Request {
    /// 组件拥有的持续管理与目录通知 pump，仅组合根调用。
    Pump,
    /// 独立在途审计 pump，避免共享 ABI 请求恢复槽。
    AuditPump,
    /// 等待 pump 就绪后连接显式启用的服务器。
    Start,
    /// 唤醒并排空组件拥有的 pump。
    Stop,
    /// 查询声明。
    Servers,
    /// 显式连接。
    Open(String),
    /// 批准当前工具目录。
    Approve(String),
    /// 发布候选组。
    Group(String),
    /// 开始 OAuth。
    Login(String),
    /// 完成 OAuth。
    Authorize(String),
    /// 撤销 OAuth。
    Logout(String),
    /// 载入声明。
    Load(String, crate::declaration::Declaration),
    /// 导出声明。
    Declaration(String),
    /// 列出资源。
    Resources(String, Option<String>),
    /// 读取资源。
    Resource(String, String),
    /// 列出提示词。
    Prompts(String, Option<String>),
    /// 展开提示词。
    Prompt(String, String, BTreeMap<String, String>),
    /// 刷新目录。
    Refresh(String),
    /// 撤销并关闭。
    Close(String),
}
/// 管理响应，已知 DTO 保留原类型。
#[derive(
    composition_compat::ComponentValue, composition_compat::PortableValue,
)]
#[component_value(name = "app.mcp_response", version = 1)]
pub enum Response {
    /// 声明身份。
    Servers(Vec<String>),
    /// 工具真实代次。
    Tools(Vec<ToolSpec>),
    /// 候选修订。
    Revision(u64),
    /// 授权 URL。
    Url(String),
    /// 完成。
    Done,
    /// 原始声明。
    Declaration(crate::declaration::Declaration),
    /// 分页目录。
    Page(crate::material::Page),
    /// 资源原文。
    Resource(Vec<crate::material::ResourceContent>),
    /// 提示词原文。
    Prompt(Vec<crate::material::PromptMessage>),
}
/// 真实模块管理处理器。
pub type Handler =
    Rc<dyn Fn(CallContext, Request) -> LocalFuture<Result<Response>>>;
/// 共享生成合同；处理器只存在于拥有实现的模块。
pub struct Management {
    handler: Handler,
}
impl Management {
    /// 将受管业务处理器绑定到固定合同。
    pub fn new(handler: Handler) -> Self {
        Self { handler }
    }
}
#[component_interface(namespace = "app", name = "mcp", version = 2, portable)]
impl Management {
    /// 仅受可信管理调用者驱动。
    pub async fn request(
        &self,
        context: CallContext,
        request: Request,
    ) -> composition_compat::Result<Result<Response>> {
        Ok((self.handler)(context, request).await)
    }
}

/// 客户端解包异常，协议 Shape 校验之后仍明确报告响应类型错误。
pub fn mismatch() -> magumu_orchestration::Error {
    magumu_orchestration::Error::Protocol("MCP管理响应类型错误".into())
}

/// 普通宿主使用同一份生成合同，避免硬编码接口版本。
pub type McpServiceClient = ManagementClient;
macro_rules! client_method {
    ($name:ident($($arg:ident: $ty:ty),*) -> $out:ty, $request:ident, $response:ident) => {
        impl ManagementClient {
            #[doc = "发送可信管理请求并核对响应分支。"]
            pub async fn $name(&self, $($arg: $ty),*)
                -> composition_compat::Result<Result<$out>> {
                Ok(self.request(Request::$request($($arg),*)).await?.and_then(|value| {
                    match value { Response::$response(value) => Ok(value), _ => Err(mismatch()) }
                }))
            }
        }
    };
}
client_method!(open(server: String) -> Vec<ToolSpec>, Open, Tools);
client_method!(approve(server: String) -> Vec<ToolSpec>, Approve, Tools);
client_method!(group(server: String) -> u64, Group, Revision);
client_method!(login(server: String) -> String, Login, Url);
client_method!(load(server: String, input: crate::declaration::Declaration)
    -> Vec<ToolSpec>, Load, Tools);
client_method!(declaration(server: String) -> crate::declaration::Declaration,
    Declaration, Declaration);
client_method!(resources(server: String, cursor: Option<String>)
    -> crate::material::Page, Resources, Page);
client_method!(resource(server: String, uri: String)
    -> Vec<crate::material::ResourceContent>, Resource, Resource);
client_method!(prompts(server: String, cursor: Option<String>)
    -> crate::material::Page, Prompts, Page);
client_method!(prompt(server: String, name: String, arguments: BTreeMap<String, String>)
    -> Vec<crate::material::PromptMessage>, Prompt, Prompt);
client_method!(refresh(server: String) -> Vec<ToolSpec>, Refresh, Tools);
macro_rules! done_method {
    ($name:ident, $request:ident) => {
        impl ManagementClient {
            #[doc = "执行管理操作并等待真实完成回执。"]
            pub async fn $name(
                &self,
                server: String,
            ) -> composition_compat::Result<Result<()>> {
                Ok(self.request(Request::$request(server)).await?.and_then(
                    |value| match value {
                        Response::Done => Ok(()),
                        _ => Err(mismatch()),
                    },
                ))
            }
        }
    };
}
done_method!(authorize, Authorize);
done_method!(logout, Logout);
done_method!(close, Close);
impl ManagementClient {
    /// 只读取模块已载入的声明，无远端发现。
    pub async fn servers(&self) -> composition_compat::Result<Vec<String>> {
        match self.request(Request::Servers).await? {
            Ok(Response::Servers(value)) => Ok(value),
            Err(error) => {
                Err(composition_compat::Error::Script(error.to_string()))
            }
            _ => Err(composition_compat::Error::Script(mismatch().to_string())),
        }
    }
}
