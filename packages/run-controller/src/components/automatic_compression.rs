//! Decide when a prepared model request should trigger automatic compression.
use crate::{Application, Error, Result};
use composition_compat::{Requirement, component_interface};

const INTERFACE: &str = "agent.automatic_compression/v1";

#[derive(composition_host::Component)]
struct AutomaticCompression {}

#[component_interface(
    namespace = "agent",
    name = "automatic_compression",
    version = 1
)]
impl AutomaticCompression {
    /// Trigger at the default budget threshold on fresh projections.
    pub fn should_compress(
        &self,
        tokens: usize,
        budget: usize,
        fresh_projection: bool,
    ) -> composition_compat::Result<bool> {
        Ok(fresh_projection && tokens as u128 * 5 > budget as u128 * 4)
    }
}

pub(crate) async fn install(
    application: &Application,
) -> Result<composition_host::InstalledComponent> {
    application
        .install::<AutomaticCompression>(AutomaticCompressionInputs {})
        .await
        .map_err(bridge)
}

/// An absent strategy leaves request admission and manual compression available.
pub(crate) async fn should_compress(
    application: &Application,
    tokens: usize,
    budget: usize,
    fresh_projection: bool,
) -> Result<bool> {
    if application
        .provider(INTERFACE)
        .await
        .map_err(bridge)?
        .is_none()
    {
        return Ok(false);
    }
    let parent = application
        .scope("context.compression_strategy", vec![])
        .await
        .map_err(bridge)?;
    let scope = match application
        .scope_in_with_requirements(
            &parent.context(),
            "context.automatic_compression",
            vec![Requirement::optional(INTERFACE.to_owned())],
        )
        .await
    {
        Ok(scope) => scope,
        Err(error) => {
            let _ = parent.close().await;
            return Err(bridge(error));
        }
    };
    let result = async {
        let context = scope.context();
        let Some(object) = context
            .require_optional_object(INTERFACE)
            .await
            .map_err(bridge)?
        else {
            return Ok(false);
        };
        let client =
            AutomaticCompressionClient::new(object, context).map_err(bridge)?;
        client
            .should_compress(tokens, budget, fresh_projection)
            .await
            .map_err(bridge)
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    let parent_cleanup = parent.close().await.map_err(bridge);
    result.and_then(|decision| cleanup.and(parent_cleanup).map(|()| decision))
}

fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("自动压缩策略组件：{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn policy_presence_changes_only_the_automatic_trigger() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let app = Application::new();
                app.start().await.unwrap();
                assert!(!should_compress(&app, 81, 100, true).await.unwrap());
                let policy = install(&app).await.unwrap();
                assert!(!should_compress(&app, 80, 100, true).await.unwrap());
                assert!(should_compress(&app, 81, 100, true).await.unwrap());
                assert!(!should_compress(&app, 81, 100, false).await.unwrap());
                policy.retire().await.unwrap();
                assert!(!should_compress(&app, 81, 100, true).await.unwrap());
                app.shutdown().await.unwrap();
            })
            .await;
    }
}
