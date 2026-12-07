//! 可选发现协议独立于生成工厂；同一 Adapter 组件显式导出才表示支持。
//! 不修改既有 describe 的指纹。Provider 的配置 Shape 升级由 Adapter v3 承载。
use super::{Candidates, DiscoverySettings};
use crate::{ModelTimeouts, Result};
use composition_compat::{
    ComponentValue, Contract, ExportObject, GuestContext, InterfaceId,
    LocalExecutor, Object, ObjectRef, component_interface,
};
use std::rc::Rc;

/// 单次发现的授权连接输入；来源只在真实HTTP请求获取。
#[derive(Clone, ComponentValue)]
#[component_value(name = "agent.discovery_request", version = 2)]
pub struct Request {
    /// Provider稳定身份，与生成及语义请求共享进程内凭据。
    pub provider: String,
    /// Provider连接地址，仅作缓存隔离，实际请求沿settings.endpoint。
    pub provider_endpoint: String,
    /// 用户显式配置的发现设置。
    pub settings: DiscoverySettings,
    /// 当前 Provider 的凭据引用，仅在 HTTP 边界读取。
    pub api_key_env: Option<String>,
    /// 直接值或受管argv命令；与环境引用互斥。
    pub api_key: Option<crate::credentials::CredentialSource>,
    /// 与当前 Provider 相同的阶段时限。
    pub timeouts: ModelTimeouts,
}

/// OpenAI models codec 的组件实现，可由 Chat 和 Responses 同源导出。
pub struct Discovery {
    application: crate::Application,
    owner: GuestContext,
    executor: LocalExecutor,
}
#[component_interface(
    namespace = "api",
    name = "discovery_template",
    version = 2
)]
impl Discovery {
    /// 声明认证和分页方式；不联网。未知 Adapter 可实现同一协议。
    pub fn describe(&self) -> composition_compat::Result<Description> {
        Ok(Description {
            authentication: "bearer".into(),
            pagination: "openai_after_or_next_page".into(),
        })
    }
    /// 宿主必须先取得 Provider 共享配额；一调用只遍历一次，不内部重试。
    pub async fn discover(
        &self,
        context: GuestContext,
        request: Request,
        cancellation: ObjectRef<
            crate::components::control::CancellationService,
        >,
    ) -> composition_compat::Result<Result<Candidates>> {
        let cancel =
            crate::components::control::CancellationServiceClient::new(
                cancellation.object,
                context.clone(),
            )?;
        let result = crate::model_bridge::discovery::discover(
            &self.application,
            self.owner.clone(),
            context,
            self.executor.clone(),
            request,
            cancel,
        )
        .await;
        Ok(result)
    }
}
/// 显式能力说明；不推测 endpoint 协议或自动选择认证方案。
#[derive(Clone, ComponentValue)]
#[component_value(name = "agent.discovery_description", version = 1)]
pub struct Description {
    /// 认证标签，由 Adapter 的实现解释。
    pub authentication: String,
    /// 分页标签，由 Adapter 的实现解释。
    pub pagination: String,
}
/// 用 API type 隔离可选能力，使未知 Adapter 也可通过组件发布发现实现。
pub fn contract(api_type: &str) -> Contract {
    let name = crate::components::adapter::contract(api_type, 1)
        .interface
        .name
        .replacen("adapter_", "discovery_", 1);
    Discovery::contract_at(InterfaceId {
        namespace: "api".into(),
        name,
        major: 2,
    })
}
/// 在 Adapter 自己的 owner 下导出共享 OpenAI models 实现。
/// Adapter 的 assembly 必须同时声明 contract(api_type)，避免旁路权限。
pub fn export_openai(
    api_type: &str,
    executor: &LocalExecutor,
    owner: GuestContext,
    audit: crate::network_audit::Client,
) -> composition_compat::Result<Object> {
    Rc::new(Discovery {
        application: audit.application(),
        owner: owner.clone(),
        executor: executor.clone(),
    })
    .export_owned(
        executor,
        owner.core_owner(),
        contract(api_type).interface,
    )
}
