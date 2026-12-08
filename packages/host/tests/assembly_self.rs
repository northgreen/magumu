//! 具名激活保留属性表达式中的Self，仍在原owner上执行初始化。
use composition_compat::{ExportObject, GuestContext, LocalExecutor, Result};
use composition_host::{Application, Component};
use std::{cell::Cell, rc::Rc};

#[derive(Component)]
#[component(initialize = Self::initialize)]
struct Local {
    #[input]
    text: String,
}

impl Local {
    async fn initialize(
        mut instance: Self,
        _: GuestContext,
        _: LocalExecutor,
    ) -> Result<Self> {
        instance.text.push_str(":initialized");
        Ok(instance)
    }
}

#[composition_compat::component_interface(
    namespace = "assembly_self",
    name = "local",
    version = 1
)]
impl Local {
    pub fn text(&self) -> Result<String> {
        Ok(self.text.clone())
    }
}

#[tokio::test]
async fn local_self_hook_runs_in_the_installed_component() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let installed = app
                .install::<Local>(LocalInputs {
                    text: "local".into(),
                })
                .await
                .unwrap();
            let caller = app
                .scope_root("self-hook", vec![Local::interface_id().key()])
                .await
                .unwrap();
            let object =
                caller.require(&Local::interface_id().key()).await.unwrap();
            let client = LocalClient::new(object, caller.context()).unwrap();

            assert_eq!(client.text().await.unwrap(), "local:initialized");

            drop(client);
            caller.close().await.unwrap();
            installed.retire().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}

/// 直接经过portable导出的本地具名桥，核对业务错误及原调用方回执。
struct Bridge(Rc<Cell<usize>>);

#[composition_compat::component_interface(
    namespace = "assembly_self",
    name = "bridge",
    version = 1,
    portable
)]
impl Bridge {
    pub fn acquire(
        &self,
    ) -> Result<composition_compat::portable::CallEffect<String>> {
        let cleaned = self.0.clone();
        Ok(composition_compat::portable::CallEffect::new(
            "bridge".into(),
            Box::new(move |_| {
                Box::pin(async move {
                    cleaned.set(cleaned.get() + 1);
                    Ok(())
                })
            }),
        ))
    }

    pub fn fail(&self) -> Result<()> {
        Err(composition_compat::Error::Script("bridge rejected".into()))
    }
}

#[tokio::test]
async fn owned_portable_bridge_preserves_error_and_caller_cleanup() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let code = app.scope_root("bridge-code", vec![]).await.unwrap();
            let caller = app.scope_root("bridge-caller", vec![]).await.unwrap();
            let cleaned = Rc::new(Cell::new(0));
            let object = Bridge::export_owned(
                Rc::new(Bridge(cleaned.clone())),
                &app.executor(),
                code.context().core_owner(),
                Bridge::interface_id(),
            )
            .unwrap();
            let client = BridgeClient::new(object, caller.context()).unwrap();

            assert_eq!(client.acquire().await.unwrap(), "bridge");
            assert!(matches!(
                client.fail().await,
                Err(composition_compat::Error::Script(message))
                    if message == "bridge rejected"
            ));
            assert_eq!(cleaned.get(), 0);
            caller.close().await.unwrap();
            assert_eq!(cleaned.get(), 1);

            drop(client);
            code.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
