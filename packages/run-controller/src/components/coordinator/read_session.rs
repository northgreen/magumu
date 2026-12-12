//! 可信宿主的只读受管会话；缓存只保存绑定，业务快照与授权结论仍由原权威提供。
use super::*;
use composition_compat::Error as CompatError;
use composition_core::Error as CoreError;
use composition_host::Scope;
use std::cell::Cell;

#[cfg(test)]
mod tests;

/// 克隆Client共享一个根下Scope；命令与组件内调用仍使用原调用级Scope。
#[derive(Default)]
pub(crate) struct SnapshotReader {
    closed: Cell<bool>,
    session: Mutex<Option<Session>>,
}

struct Session {
    scope: Scope,
    object: Object,
    service: CoordinatorServiceClient,
}

impl SnapshotReader {
    pub(super) async fn overview(
        &self,
        client: &Client,
    ) -> Result<RuntimeOverview> {
        client.wait_ready().await?;
        let service = self.service(&client.application()).await?;
        service.overview().await.map_err(bridge)?
    }

    pub(super) async fn snapshot(&self, client: &Client) -> Result<Snapshot> {
        client.wait_ready().await?;
        let service = self.service(&client.application()).await?;
        service.snapshot().await.map_err(bridge)?
    }

    async fn service(
        &self,
        app: &Application,
    ) -> Result<CoordinatorServiceClient> {
        let mut session = self.session.lock().await;
        if self.closed.get() {
            return Err(Error::Interrupted);
        }
        if session.is_none() {
            *session = Some(Session::open(app).await?);
        }
        // 缓存只省去图挂载/退役；每次读取仍检查当前发布授权。
        let current = session.as_ref().unwrap();
        let recover = match current.check().await {
            Ok(()) => return Ok(current.service.clone()),
            Err(CompatError::CapabilityRevoked) => true,
            Err(CompatError::Core(CoreError::StaleActivation)) => false,
            Err(error) => return Err(bridge(error)),
        };
        session
            .take()
            .unwrap()
            .scope
            .close()
            .await
            .map_err(bridge)?;
        if recover {
            app.recover_revoked_authority("coordinator", INTERFACE)
                .await
                .map_err(bridge)?;
        }
        let current = Session::open(app).await?;
        current.check().await.map_err(bridge)?;
        let service = current.service.clone();
        *session = Some(current);
        Ok(service)
    }

    /// 停止Actor前释放绑定及Scope；Application关闭仍由core排空在途调用。
    pub(crate) async fn close(&self) -> Result<()> {
        // 关闭开始后禁止后续读取重新挂载根Scope。
        self.closed.set(true);
        if let Some(session) = self.session.lock().await.take() {
            session.scope.close().await.map_err(bridge)?;
        }
        Ok(())
    }
}

impl Session {
    /// 依赖替换可能重激活同一个Fiber；旧context和旧门面均须失效。
    async fn check(&self) -> composition_compat::Result<()> {
        self.object.check_grants()?;
        let _caller = self.scope.context().core_owner().pin_live().await?;
        let _target = self.object.pin_live_owner().await?;
        Ok(())
    }

    async fn open(application: &Application) -> Result<Self> {
        let scope = application
            .scope_root("coordinator.snapshot.reader", vec![INTERFACE.into()])
            .await
            .map_err(bridge)?;
        let bound = async {
            let object = scope.require(INTERFACE).await.map_err(bridge)?;
            let context = scope.context();
            let service =
                CoordinatorServiceClient::new(object.clone(), context);
            let service = service.map_err(bridge)?;
            Ok::<_, Error>((object, service))
        }
        .await;
        match bound {
            Ok((object, service)) => Ok(Self {
                scope,
                object,
                service,
            }),
            Err(error) => {
                scope.close().await.map_err(bridge)?;
                Err(error)
            }
        }
    }
}
