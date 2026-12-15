//! UI 专用域交接：后台负责业务装配，前台只接收设置与拥有型快照。
use super::*;
use futures_util::FutureExt;
use magumu_tui::components::DesktopSession;
use std::{future::Future, pin::Pin};
use tokio::sync::oneshot;
mod review;
pub(super) use review::run_review;

type UiFuture<'a> = Pin<Box<dyn Future<Output = Result<()>> + 'a>>;
type UiRun<'a> = futures_util::future::Shared<UiFuture<'a>>;

/// 前台拥有的展示设置，真实业务服务及其守卫留在后台。
struct UiSettings {
    default_role: String,
    theme: magumu_tui::configuration::theme::ThemeConfig,
    images: magumu_tui::configuration::ImageSettings,
    terminal: magumu_tui::embedded_terminal::Settings,
    bindings: magumu_tui::Bindings,
    localization: magumu_i18n::Settings,
    resources: Vec<magumu_tui::localization::Registration>,
}

struct BackendSetup {
    manager: Rc<components::Manager>,
    manifests: Vec<ComponentConfig>,
    providers: Vec<ProviderConfig>,
    directory: PathBuf,
    knowledge: magumu_run_controller::knowledge::KnowledgeRuntime,
    mcp_available: bool,
}

impl TuiSetup {
    fn split(self) -> (UiSettings, BackendSetup) {
        (
            UiSettings {
                default_role: self.default_role,
                theme: self.theme,
                images: self.images,
                terminal: self.terminal,
                bindings: self.bindings,
                localization: self.localization,
                resources: self.localized_resources,
            },
            BackendSetup {
                manager: self.manager,
                manifests: self.manifests,
                providers: self.discovery_providers,
                directory: self.discovery_directory,
                knowledge: self.knowledge,
                mcp_available: self.mcp_available,
            },
        )
    }
}

/// 每个阶段均有唯一接收者；前台退出会撤销尚未接受的后台等待。
struct UiHandshake {
    mounted: oneshot::Sender<composition_compat::GuestContext>,
    backend: oneshot::Receiver<Result<()>>,
    prepared: oneshot::Sender<Result<()>>,
    activated: oneshot::Receiver<Result<String>>,
}
struct BackendHandshake {
    mounted: oneshot::Receiver<composition_compat::GuestContext>,
    backend: oneshot::Sender<Result<()>>,
    prepared: oneshot::Receiver<Result<()>>,
    activated: oneshot::Sender<Result<String>>,
}
fn handshake() -> (UiHandshake, BackendHandshake) {
    let (mounted, owner) = oneshot::channel();
    let (backend, ready) = oneshot::channel();
    let (prepared, preparation) = oneshot::channel();
    let (activated, activation) = oneshot::channel();
    (
        UiHandshake {
            mounted,
            backend: ready,
            prepared,
            activated: activation,
        },
        BackendHandshake {
            mounted: owner,
            backend,
            prepared: preparation,
            activated,
        },
    )
}
fn protocol(error: impl std::fmt::Display) -> Error {
    Error::Protocol(format!("UI 执行域交接失败：{error}"))
}

async fn wait_stage<T>(
    ui: &mut UiRun<'_>,
    stage: impl Future<Output = Result<T>>,
) -> Result<Option<T>> {
    tokio::select! {
        // 每个阶段使用独立观察者；已经返回Ready的Shared句柄不能再次轮询。
        result = ui.clone() => result.map(|()| None),
        result = stage => result.map(Some),
    }
}

/// 交接发送端随前台退出释放时，沿用前台的真实退出结果。
async fn wait_message<T>(
    ui: &mut UiRun<'_>,
    message: oneshot::Receiver<T>,
) -> Result<Option<T>> {
    tokio::select! {
        result = ui.clone() => result.map(|()| None),
        result = message => match result {
            Ok(value) => Ok(Some(value)),
            Err(_) => ui.clone().await.map(|()| None),
        },
    }
}

impl UiSettings {
    async fn configure(
        self,
        ui: DesktopSession,
        handoff: UiHandshake,
    ) -> Result<()> {
        ui.configure_default_role(self.default_role)?;
        ui.configure_images(self.images)?;
        ui.configure_terminal(self.terminal).await?;
        ui.configure_localization(self.localization.language, self.resources)?;
        handoff
            .mounted
            .send(ui.owner_context())
            .map_err(|_| Error::Interrupted)?;
        handoff.backend.await.map_err(protocol)??;
        let result = presentation::configure(&ui, self.theme).await;
        let _ = handoff.prepared.send(result.clone());
        result?;
        let status = handoff.activated.await.map_err(protocol)??;
        ui.configure_project_trust(status);
        Ok(())
    }
}

/// 完整业务启动后的前台交接；唯一 Application 继续由调用者持有。
pub(super) async fn run(
    application: &Application,
    startup: &Startup,
    client: Client,
    setup: TuiSetup,
) -> Result<()> {
    let domain = application.ui_domain().await.map_err(protocol)?;
    let snapshot = client.snapshot().await?;
    let (settings, backend) = setup.split();
    let bindings = settings.bindings.clone();
    let (local, remote) = handshake();
    let ui: UiFuture<'_> = Box::pin(async move {
        domain
            .run(move |application| {
                Box::pin(async move {
                    Ok(magumu_tui::run_bootstrap_in_application(
                        application,
                        bindings,
                        move |ui| async move {
                            ui.attach_snapshot(snapshot).await?;
                            settings.configure(ui, local).await
                        },
                    )
                    .await)
                })
            })
            .await
            .map_err(protocol)?
    });
    let mut ui = ui.shared();
    let result =
        finish_setup(application, startup, &client, backend, remote, &mut ui)
            .await;
    match result {
        Ok(false) => Ok(()),
        result => result.map(|_| ()).and(ui.await),
    }
}

async fn finish_setup(
    application: &Application,
    startup: &Startup,
    client: &Client,
    setup: BackendSetup,
    handoff: BackendHandshake,
    ui: &mut UiRun<'_>,
) -> Result<bool> {
    let Some(parent) = wait_message(ui, handoff.mounted).await? else {
        return Ok(false);
    };
    let installed = wait_stage(ui, async {
        let result = install_backend(application, client, setup, parent).await;
        let _ = handoff.backend.send(result.clone());
        result
    })
    .await?;
    if installed.is_none() {
        return Ok(false);
    }
    let Some(prepared) = wait_message(ui, handoff.prepared).await? else {
        return Ok(false);
    };
    prepared?;
    super::startup_timing::record_assembly(application, "tui").await;
    let activation = project_trust::commit_activation(startup)
        .map(|()| startup.trust_status.to_owned());
    let _ = handoff.activated.send(activation.clone());
    activation.map(|_| true)
}

async fn install_backend(
    application: &Application,
    client: &Client,
    setup: BackendSetup,
    parent: composition_compat::GuestContext,
) -> Result<()> {
    let started = std::time::Instant::now();
    setup.manager.set_ui(parent.clone());
    setup.manager.install_official_ui(&setup.manifests).await?;
    record_ui_setup_stage("official_modules", started);
    setup
        .manager
        .install_many(
            setup
                .manifests
                .into_iter()
                .filter(ComponentConfig::is_ui)
                .collect(),
        )
        .await?;
    setup.manager.install_commands(&parent).await?;
    record_ui_setup_stage("component_commands", started);
    magumu::collaboration_commands::install(application, &parent).await?;
    sources::commands::install(application, &parent).await?;
    if setup.mcp_available {
        magumu::mcp::commands::install(application, &parent, client.clone())
            .await?;
    }
    sources::prompts::commands::install(application, &parent, client.clone())
        .await?;
    sources::skills::commands::install(application, &parent, client.clone())
        .await?;
    record_ui_setup_stage("input_commands", started);
    magumu::model_discovery::commands::install(
        application,
        &parent,
        setup.providers,
        setup.directory,
    )
    .await?;
    magumu::knowledge::commands::install(application, &parent, setup.knowledge)
        .await?;
    record_ui_setup_stage("model_commands", started);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn early_ui_exit_can_be_observed_by_each_stage_and_final_cleanup() {
        let run: UiFuture<'_> = Box::pin(async { Ok(()) });
        let mut ui = run.shared();
        for _ in 0..3 {
            assert_eq!(
                wait_stage(&mut ui, std::future::pending::<Result<()>>()).await,
                Ok(None),
            );
        }
        assert_eq!(ui.await, Ok(()));
    }

    #[tokio::test]
    async fn abandoned_handshake_preserves_the_frontend_exit_result() {
        for result in [Ok(()), Err(Error::Interrupted)] {
            let (send, receive) = oneshot::channel::<()>();
            let expected = result.clone();
            let run: UiFuture<'_> = Box::pin(async move {
                drop(send);
                tokio::task::yield_now().await;
                result
            });
            let mut ui = run.shared();
            assert_eq!(
                wait_message(&mut ui, receive).await,
                expected.clone().map(|()| None)
            );
            assert_eq!(ui.await, expected);
        }
    }
}
