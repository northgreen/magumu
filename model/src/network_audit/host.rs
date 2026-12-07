//! 审计沿原应用权威建立主域或工作域作用域。
use composition_compat::{GuestContext, Object, Result};
use composition_host::{Application, ExecutionScope, LocalHost, Scope};

#[derive(Clone)]
pub(super) enum Host {
    Application(Application),
    Domain(Box<LocalHost>),
}
pub(super) enum AuditScope {
    Application(Scope),
    Domain(ExecutionScope),
}
impl Host {
    pub(super) async fn scope(
        &self,
        name: &str,
        dependencies: Vec<String>,
    ) -> Result<AuditScope> {
        match self {
            Self::Application(host) => host
                .scope(name, dependencies)
                .await
                .map(AuditScope::Application),
            Self::Domain(host) => {
                host.scope(name, dependencies).await.map(AuditScope::Domain)
            }
        }
    }
}
impl AuditScope {
    pub(super) fn context(&self) -> GuestContext {
        match self {
            Self::Application(scope) => scope.context(),
            Self::Domain(scope) => scope.context(),
        }
    }
    pub(super) async fn require(&self, interface: &str) -> Result<Object> {
        match self {
            Self::Application(scope) => scope.require(interface).await,
            Self::Domain(scope) => scope.require(interface).await,
        }
    }
    pub(super) async fn close(self) -> Result<()> {
        match self {
            Self::Application(scope) => scope.close().await,
            Self::Domain(scope) => scope.close().await,
        }
    }
}
