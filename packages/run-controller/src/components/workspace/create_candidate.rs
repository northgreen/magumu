use super::bridge;
use crate::{Application, Error, Result, protocol::PathValue, vcs};
use composition_compat::{ExportObject, GuestContext, component_interface};

const INTERFACE: &str = "agent.workspace_create_candidate/v1";

#[derive(composition_host::Component)]
pub(super) struct WorkspaceCreateCandidate {
    #[inject]
    directory: vcs::DirectoryClient,
}

#[component_interface(
    namespace = "agent",
    name = "workspace_create_candidate",
    version = 1
)]
impl WorkspaceCreateCandidate {
    /// 检查源仓库是否可用，结果不携带写入能力。
    pub async fn check_repository(
        &self,
        caller: GuestContext,
        root: PathValue,
    ) -> composition_compat::Result<Result<()>> {
        let repository = self.directory.in_context(caller).open(root).await?;
        Ok(repository.map_err(vcs::agent_error).and_then(|repository| {
            repository
                .map(|_| ())
                .ok_or_else(|| vcs::agent_error(vcs::Failure::NotRepository))
        }))
    }
}

pub(super) async fn install(application: &Application) -> Result<()> {
    if let Ok(previous) =
        application.interfaces().describe_descriptor(INTERFACE)
    {
        if previous.fingerprint()
            != WorkspaceCreateCandidate::contract_descriptor()
                .map_err(bridge)?
                .fingerprint()
        {
            return Err(Error::Configuration("工作区候选契约不匹配".into()));
        }
        return Ok(());
    }
    application
        .install::<WorkspaceCreateCandidate>(WorkspaceCreateCandidateInputs {})
        .await
        .map_err(bridge)?;
    Ok(())
}
