//! 统一主域和工作域的受管作用域操作。
use composition_compat::{GuestContext, LocalExecutor, Result};
use composition_host::{Application, ExecutionScope, LocalHost, Scope};

#[derive(Clone)]
pub(super) enum Host {
    Application(Application),
    Domain(std::rc::Rc<LocalHost>),
}

pub(super) enum Execution {
    Application(Scope),
    Domain(ExecutionScope),
}

impl Host {
    pub(super) fn executor(&self) -> LocalExecutor {
        match self {
            Self::Application(host) => host.executor(),
            Self::Domain(host) => host.executor(),
        }
    }

    pub(super) async fn scope(&self, name: &str) -> Result<Execution> {
        match self {
            Self::Application(host) => {
                host.scope(name, vec![]).await.map(Execution::Application)
            }
            Self::Domain(host) => {
                host.scope(name, vec![]).await.map(Execution::Domain)
            }
        }
    }

    pub(super) async fn scope_in(
        &self,
        parent: &GuestContext,
        name: &str,
    ) -> Result<Execution> {
        match self {
            Self::Application(host) => host
                .scope_in(parent, name, vec![])
                .await
                .map(Execution::Application),
            Self::Domain(host) => host
                .scope_in(parent, name, vec![])
                .await
                .map(Execution::Domain),
        }
    }
}

impl Execution {
    pub(super) fn context(&self) -> GuestContext {
        match self {
            Self::Application(scope) => scope.context(),
            Self::Domain(scope) => scope.context(),
        }
    }

    pub(super) async fn close(self) -> Result<()> {
        match self {
            Self::Application(scope) => scope.close().await,
            Self::Domain(scope) => scope.close().await,
        }
    }
}
