use super::{UiFuture, UiRun, protocol};
use composition_compat::{ExportObject, component_interface};
use composition_host::{Application, ComponentAssembly, UiDomain};
use futures_util::FutureExt;
use magumu_session_api::{Error, Result};
use magumu_tui::{Bindings, components::DesktopSession};
use std::{cell::RefCell, future::Future, rc::Rc};

type Bootstrap = Box<dyn FnOnce(DesktopSession) -> UiFuture<'static> + Send>;

struct Launch {
    bindings: Bindings,
    bootstrap: Bootstrap,
}

#[derive(composition_host::Component)]
struct TuiEntry {
    #[input]
    domain: UiDomain,
    #[input]
    launch: Rc<RefCell<Option<Launch>>>,
}

#[component_interface(namespace = "app", name = "tui", version = 1)]
impl TuiEntry {
    pub async fn run(&self) -> composition_compat::Result<Result<()>> {
        let Some(Launch {
            bindings,
            bootstrap,
        }) = self.launch.take()
        else {
            return Ok(Err(Error::InvalidTransition("TUI 已启动".into())));
        };
        self.domain
            .run(move |application| {
                Box::pin(async move {
                    Ok(magumu_tui::run_bootstrap_in_application(
                        application,
                        bindings,
                        bootstrap,
                    )
                    .await)
                })
            })
            .await
    }
}

pub(super) async fn with_entry<Fut>(
    application: &Application,
    domain: UiDomain,
    bindings: Bindings,
    bootstrap: impl FnOnce(DesktopSession) -> UiFuture<'static> + Send + 'static,
    drive: impl FnOnce(UiRun<'static>) -> Fut,
) -> Result<()>
where
    Fut: Future<Output = Result<()>>,
{
    let prepared = TuiEntry::prepare(TuiEntryInputs {
        domain,
        launch: Rc::new(RefCell::new(Some(Launch {
            bindings,
            bootstrap: Box::new(bootstrap),
        }))),
    })
    .map_err(protocol)?;
    super::super::product_entry::run(
        application,
        "tui-entry",
        application.install_prepared(prepared),
        async {
            let ui: UiFuture<'static> =
                Box::pin(call_once(application.clone()));
            drive(ui.shared()).await
        },
        async |entry| entry.retire().await,
    )
    .await
}

async fn call_once(application: Application) -> Result<()> {
    let interface = TuiEntry::interface_id().key();
    let scope = application
        .scope("tui.run", vec![interface.clone()])
        .await
        .map_err(protocol)?;
    let result = async {
        let object = scope.require(&interface).await.map_err(protocol)?;
        let client =
            TuiEntryClient::new(object, scope.context()).map_err(protocol)?;
        client.run().await.map_err(protocol)?
    }
    .await;
    result.and(scope.close().await.map_err(protocol))
}
