//! LSP受管能力的宿主生命周期与长期进程记账投影。
use crate::tools::provider::{self, AccountingErrors};
use crate::{Application, Error, Result};
use composition_compat::portable::ServiceRef;
use magumu_tools_provider::hosting::{Binding, LifetimeClient, LspSession};
use std::{cell::Cell, rc::Rc};
use tokio::sync::Mutex;

pub(super) struct Session {
    scope: composition_host::Scope,
    session: LspSession,
}
pub(super) struct State {
    pub application: Application,
    pub retired: Cell<bool>,
    settings: super::Settings,
    trusted: bool,
    pub(super) session: Mutex<Option<Session>>,
    failures: AccountingErrors,
    pub(super) process_owner: String,
}
impl State {
    pub fn new(
        application: Application,
        settings: super::Settings,
        trusted: bool,
    ) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let identity = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
                id.checked_add(1)
            })
            .expect("LSP会话身份耗尽");
        Self {
            application,
            settings,
            trusted,
            retired: Cell::new(false),
            session: Mutex::new(None),
            failures: Rc::default(),
            process_owner: format!("lsp.session.{identity}"),
        }
    }
    pub fn result<T>(&self, result: Result<T>) -> Result<T> {
        match self.failures.borrow_mut().take() {
            Some(error) => Err(error),
            None => result,
        }
    }
    pub async fn binding(&self, name: &str, run: crate::Id) -> Result<Binding> {
        let mut session = self.session.lock().await;
        if self.retired.get() {
            return Err(Error::Lsp(super::Failure::Retired));
        }
        if session.is_none() {
            *session = Some(self.open().await?);
        }
        crate::resources::session_bridge::associate(
            &self.application,
            self.process_owner.clone(),
            run,
        )
        .await?;
        session
            .as_ref()
            .expect("已准备LSP会话")
            .session
            .bindings
            .iter()
            .find(|binding| binding.spec.name == name)
            .cloned()
            .ok_or_else(|| Error::ToolUnavailable(name.into()))
    }
    async fn open(&self) -> Result<Session> {
        // 记账对象绑定长期LSP作用域，首次调用结束后仍保留核销能力。
        let scope = self
            .application
            .scope_root("lsp.owner", vec![])
            .await
            .map_err(provider::bridge)?;
        let result = self.open_in(&scope).await;
        match result {
            Ok(session) => Ok(Session { scope, session }),
            Err(error) => {
                scope.close().await.map_err(provider::bridge)?;
                Err(error)
            }
        }
    }
    async fn open_in(
        &self,
        owner: &composition_host::Scope,
    ) -> Result<LspSession> {
        let context = provider::managed(&self.application, owner.context());
        let accounting = provider::session_accounting(
            &self.application,
            self.process_owner.clone(),
            self.failures.clone(),
        );
        let accounting = ServiceRef::new(
            context
                .publish(Rc::new(accounting))
                .map_err(provider::bridge)?,
        )
        .map_err(provider::bridge)?;
        let (scope, factory) = provider::factory(&self.application).await?;
        let servers = self
            .settings
            .servers
            .iter()
            .cloned()
            .map(Into::into)
            .collect();
        let result = factory
            // 会话清理回执归长期owner；发现Scope只负责取得工厂能力。
            .in_context(context)
            .lsp(servers, self.trusted, accounting)
            .await
            .map_err(provider::bridge)
            .and_then(|result| result.map_err(Into::into));
        let closed = scope.close().await.map_err(provider::bridge);
        result.and_then(|value| closed.map(|_| value))
    }
    pub async fn close(&self) -> Result<()> {
        let Some(session) = self.session.lock().await.take() else {
            return Ok(());
        };
        let result = async {
            let context =
                provider::managed(&self.application, session.scope.context());
            LifetimeClient::new(session.session.lifetime.object, context)
                .map_err(provider::bridge)?
                .close()
                .await
                .map_err(provider::bridge)?
                .map_err(Error::from)
        }
        .await;
        let closed = session.scope.close().await.map_err(provider::bridge);
        self.result(result).and(closed)
    }
}
