//! 首屏信任选择经拥有型消息交给后台，装配期间前台持续处理终端事件。
use super::*;

/// 受限首屏与正常业务运行使用同一专用 UI 域。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_review(
    application: &Application,
    cli: &Cli,
    startup: &mut Startup,
    diagnostics: &Rc<logging::Logging>,
    runtime_time: std::time::SystemTime,
    lsp_runtime: &mut Option<magumu_run_controller::lsp::Runtime>,
    mcp_runtime: &mut Option<magumu::mcp::Runtime>,
) -> Result<()> {
    application.start().await.map_err(protocol)?;
    let domain = application.ui_domain().await.map_err(protocol)?;
    let bindings = startup.bindings.clone();
    let panel = magumu_tui::project_trust::ReviewPanel {
        project: startup.project.workspace.display().to_string(),
        changes: startup.review.changes.clone(),
    };
    let (chosen, choice) = oneshot::channel();
    let (installed, installation) = oneshot::channel::<Result<Activation>>();
    let (local, remote) = handshake();
    let bootstrap = move |ui| {
        Box::pin(review_project(ui, panel, chosen, installation, local))
            as UiFuture<'static>
    };
    entry::with_entry(
        application,
        domain,
        bindings,
        bootstrap,
        |mut ui| async move {
            let Some(decision) = wait_message(&mut ui, choice).await? else {
                return Ok(());
            };
            let mut running = None;
            let prepared = wait_stage(&mut ui, async {
                let result = prepare_review(
                    application,
                    cli,
                    startup,
                    diagnostics,
                    runtime_time,
                    lsp_runtime,
                    mcp_runtime,
                    decision,
                )
                .await;
                match result {
                    Ok(mut value) => {
                        let (settings, backend) =
                            project_trust::setup(&value).split();
                        let snapshot = std::mem::take(&mut value.snapshot);
                        running = Some(value);
                        installed
                            .send(Ok(Activation { snapshot, settings }))
                            .map_err(|_| Error::Interrupted)?;
                        Ok(backend)
                    }
                    Err(error) => {
                        let _ = installed.send(Err(error.clone()));
                        Err(error)
                    }
                }
            })
            .await;
            let result = match prepared {
                Ok(Some(backend)) => {
                    let active = running.as_ref().expect("已交付运行配置");
                    finish_setup(
                        application,
                        startup,
                        &active.client,
                        backend,
                        remote,
                        &mut ui,
                    )
                    .await
                    .map(|_| ())
                }
                Ok(None) => Ok(()),
                Err(error) => Err(error),
            };
            let result = result.and(ui.await);
            match running {
                Some(value) => result.and(value.background.shutdown().await),
                None => result,
            }
        },
    )
    .await
}

async fn review_project(
    ui: DesktopSession,
    panel: magumu_tui::project_trust::ReviewPanel,
    chosen: oneshot::Sender<Decision>,
    installation: oneshot::Receiver<Result<Activation>>,
    handoff: UiHandshake,
) -> Result<()> {
    let decision = ui.confirm_project_trust(panel).await?;
    chosen.send(decision).map_err(|_| Error::Interrupted)?;
    ui.dispatch(magumu_tui::components::InputAction::Notice(
        "正在装配已确认的启动来源…".into(),
    ))
    .await?;
    let activation = installation.await.map_err(protocol)??;
    ui.attach_snapshot(activation.snapshot).await?;
    activation.settings.configure(ui, handoff).await
}

struct Activation {
    snapshot: Snapshot,
    settings: UiSettings,
}

#[allow(clippy::too_many_arguments)]
async fn prepare_review(
    application: &Application,
    cli: &Cli,
    startup: &mut Startup,
    diagnostics: &Rc<logging::Logging>,
    runtime_time: std::time::SystemTime,
    lsp_runtime: &mut Option<magumu_run_controller::lsp::Runtime>,
    mcp_runtime: &mut Option<magumu::mcp::Runtime>,
    decision: Decision,
) -> Result<Running> {
    startup.resolve_project_review(decision)?;
    let tool =
        install_runtime(application, cli, startup, diagnostics, runtime_time)
            .await?
            .ok_or_else(|| Error::Protocol("交互启动未返回运行配置".into()))?;
    install_agent_runtime(
        application,
        cli,
        startup,
        tool,
        lsp_runtime,
        mcp_runtime,
    )
    .await
}
