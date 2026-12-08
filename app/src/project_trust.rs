//! 首屏后的信任选择与一次性项目激活，生命周期归原 Application。
use super::*;

impl Startup {
    /// 用户确认后冻结项目来源；读前与读后都核对启动审查身份。
    fn resolve_project_review(&mut self, decision: Decision) -> Result<()> {
        self.review_pending = false;
        self.decision = decision;
        self.trust_project = decision != Decision::Restricted;
        self.project.trusted = self.trust_project;
        self.review.bind_persistent(decision == Decision::Remember);
        if !self.trust_project {
            return Ok(());
        }
        self.review.verify(&self.project)?;
        sources::migration::require_migration(
            &self.project.root.join(".magumu"),
        )?;
        self.selection.project_trusted = true;
        let compilation = composition_config::CompilationScope::enter();
        let loaded = sources::load_config(&self.selection)?;
        self.review.verify(&self.project)?;
        configuration::discovery::catalog(&loaded.document)?
            .compile()?
            .validate(&loaded.document)
            .map_err(|error| Error::Configuration(error.to_string()))?;
        drop(compilation);
        self.loaded = loaded;
        self.trust_status = match decision {
            Decision::Once => "项目：仅本次信任",
            Decision::Remember => "项目：已审查 worktree",
            Decision::Restricted => "项目：受限",
        };
        Ok(())
    }
}

/// 主界面持有终端，启动 future 仅负责确认和原有装配步骤。
pub(super) async fn run(
    application: &Application,
    cli: &Cli,
    startup: &mut Startup,
    diagnostics: &Rc<logging::Logging>,
    runtime_time: std::time::SystemTime,
    lsp_runtime: &mut Option<magumu_run_controller::lsp::Runtime>,
    mcp_runtime: &mut Option<magumu::mcp::Runtime>,
) -> Result<()> {
    application
        .start()
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    let mut running = None;
    let bindings = startup.bindings.clone();
    let result =
        magumu_tui::run_with_bootstrap(application.clone(), bindings, |ui| {
            let running = &mut running;
            async move {
                let decision = ui
                    .confirm_project_trust(
                        magumu_tui::project_trust::ReviewPanel {
                            project: startup
                                .project
                                .workspace
                                .display()
                                .to_string(),
                            changes: startup.review.changes.clone(),
                        },
                    )
                    .await?;
                ui.dispatch(magumu_tui::components::InputAction::Notice(
                    "正在装配已确认的启动来源…".into(),
                ))
                .await?;
                startup.resolve_project_review(decision)?;
                let tool = install_runtime(
                    application,
                    cli,
                    startup,
                    diagnostics,
                    runtime_time,
                )
                .await?
                .ok_or_else(|| {
                    Error::Protocol("交互启动未返回运行配置".into())
                })?;
                *running = Some(
                    install_agent_runtime(
                        application,
                        cli,
                        startup,
                        tool,
                        lsp_runtime,
                        mcp_runtime,
                    )
                    .await?,
                );
                let installed = running.as_ref().unwrap();
                ui.attach_agent(&installed.client).await?;
                configure_tui(
                    application,
                    installed.client.clone(),
                    setup(installed),
                    ui.clone(),
                )
                .await?;
                commit_activation(startup)?;
                ui.configure_project_trust(startup.trust_status.into());
                Ok(installed.client.clone())
            }
        })
        .await;
    match running {
        Some(running) => result.and(running.background.shutdown().await),
        None => result,
    }
}

/// UI 配置只复制拥有型设置，运行守卫留在外层直到终端结束。
fn setup(running: &Running) -> TuiSetup {
    TuiSetup {
        manager: running.manager.clone(),
        default_role: running.default_role.clone(),
        theme: running.theme.clone(),
        images: running.images.clone(),
        terminal: running.terminal.clone(),
        bindings: running.bindings.clone(),
        localization: running.localization.clone(),
        localized_resources: running.localized_resources.clone(),
        manifests: running.manifests.clone(),
        discovery_providers: running.discovery_providers.clone(),
        discovery_directory: running.discovery_directory.clone(),
        knowledge: running.knowledge.clone(),
        mcp_available: running.mcp_available,
    }
}

/// 完整启动交接前提交审批；关闭阶段沿用冻结结果。
pub(super) fn commit_activation(startup: &Startup) -> Result<()> {
    if should_remember(startup.decision, true, true)
        && !startup.project_activated.get()
    {
        startup.review.remember(&startup.project)?;
    }
    startup.project_activated.set(true);
    Ok(())
}

/// 只有成功激活的会话才能提交持久批准。
pub(super) fn should_remember(
    decision: Decision,
    activated: bool,
    succeeded: bool,
) -> bool {
    decision == Decision::Remember && activated && succeeded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancelling_after_remember_choice_keeps_approval_uncommitted() {
        let activated = std::cell::Cell::new(false);
        let decision = std::cell::Cell::new(Decision::Restricted);
        let (chosen, choice) = tokio::sync::oneshot::channel();
        {
            let activation = async {
                decision.set(Decision::Remember);
                chosen.send(()).unwrap();
                std::future::pending::<()>().await;
                activated.set(true);
            };
            tokio::pin!(activation);
            tokio::select! {
                _ = &mut activation => panic!("装配闸门应持续等待"),
                _ = choice => {},
            }
        }
        assert!(!should_remember(decision.get(), activated.get(), true));
        assert!(should_remember(Decision::Remember, true, true));
    }
}
