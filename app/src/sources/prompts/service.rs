//! Trusted preset publishing interface, separate from Skills and system instructions.
use super::{Catalog, Snapshot};
use composition_compat::component_interface;
#[derive(composition_host::Component)]
pub struct PromptService {
    #[input]
    catalog: Catalog,
}
#[component_interface(namespace = "app", name = "prompts", version = 1)]
impl PromptService {
    pub fn snapshot(&self) -> composition_compat::Result<Snapshot> {
        Ok(self.catalog.snapshot())
    }
    pub fn reload(&self) -> composition_compat::Result<magumu_agent::Result<Snapshot>> {
        Ok(self.catalog.reload().map_err(super::source_error))
    }
    pub fn expand_for(
        &self,
        workspace: magumu_agent::protocol::PathValue,
        name: String,
        generation: u64,
        args: String,
    ) -> composition_compat::Result<magumu_agent::Result<String>> {
        let Ok(workspace) = std::path::PathBuf::try_from(workspace) else {
            return Ok(Err(magumu_agent::Error::InvalidArguments(
                "prompt workspace".into(),
            )));
        };
        Ok(self
            .catalog
            .expand_for(&workspace, &name, generation, &args))
    }
    pub fn revoke_project(&self) -> composition_compat::Result<()> {
        self.catalog.revoke_project();
        Ok(())
    }
}
pub async fn install(
    app: &composition_host::Application,
    catalog: Catalog,
) -> magumu_agent::Result<()> {
    app.install::<PromptService>(PromptServiceInputs { catalog })
        .await
        .map_err(|e| magumu_agent::Error::Protocol(e.to_string()))?;
    Ok(())
}
