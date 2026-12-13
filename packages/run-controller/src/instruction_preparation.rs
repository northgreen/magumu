//! 创建事务中的受管指令准备；请求投影只消费已冻结值。
use crate::{
    Application, Error, Id, Result, coordinator::Engine,
    instructions::InstructionScope,
};
use composition_compat::Requirement;
use magumu_session_api::components::instruction_preparation::{
    INTERFACE, InstructionPreparationServiceClient,
};
use std::{collections::BTreeMap, path::Path};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod tests;
mod workspace_recovery;

fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("指令准备组件调用失败：{error}"))
}

enum Preparation {
    Freeze(Id, InstructionScope),
    Inherit(Id, Id),
    Release(Id),
    Probe,
}

async fn prepare(
    application: &Application,
    required: bool,
    operation: Preparation,
    cancel: &CancellationToken,
) -> Result<bool> {
    if !required
        && application
            .provider(INTERFACE)
            .await
            .map_err(bridge)?
            .is_none()
    {
        return Ok(false);
    }
    let parent_scope = application
        .scope("agent.instructions", vec![])
        .await
        .map_err(bridge)?;
    let requirement = if required {
        Requirement::required(INTERFACE.to_owned())
    } else {
        Requirement::optional(INTERFACE.to_owned())
    };
    let scope = match application
        .scope_in_with_requirements(
            &parent_scope.context(),
            "agent.instructions.prepare",
            vec![requirement],
        )
        .await
    {
        Ok(scope) => scope,
        Err(error) => {
            let _ = parent_scope.close().await;
            return Err(bridge(error));
        }
    };
    let root_cancel = application.cancellation();
    let result = async {
        let object = scope
            .context()
            .require_optional_object(INTERFACE)
            .await
            .map_err(bridge)?;
        let Some(object) = object else {
            return if required {
                Err(Error::Protocol("指令准备服务已撤销".into()))
            } else {
                Ok(false)
            };
        };
        let client =
            InstructionPreparationServiceClient::new(object, scope.context())
                .map_err(bridge)?;
        let releasing = matches!(operation, Preparation::Release(_));
        let call = async {
            match operation {
                Preparation::Freeze(session, input) => {
                    client.freeze(session, input).await.map_err(bridge)?
                }
                Preparation::Inherit(session, source) => {
                    client.inherit(session, source).await.map_err(bridge)?
                }
                Preparation::Probe => Ok(()),
                Preparation::Release(session) => {
                    client.release(session).await.map_err(bridge)?
                }
            }
        };
        if releasing {
            return call.await.map(|()| true);
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            _ = root_cancel.cancelled() => Err(Error::Cancelled),
            result = call => result.map(|()| true),
        }
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    let parent_cleanup = parent_scope.close().await.map_err(bridge);
    if matches!(&result, Ok(_) | Err(Error::WorkspaceUnavailable(_))) {
        cleanup.and(parent_cleanup)?;
    }
    result
}

impl Engine {
    pub(crate) async fn release_instructions(&self, session: Id) -> Result<()> {
        if !self.instructions_required {
            return Ok(());
        }
        prepare(
            &self.client.application(),
            true,
            Preparation::Release(session),
            &CancellationToken::new(),
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn drain_instruction_releases(&mut self) -> Result<()> {
        while let Some(session) = self.instruction_releases.first().copied() {
            self.release_instructions(session).await?;
            self.instruction_releases.remove(&session);
        }
        Ok(())
    }

    pub(crate) async fn discard_instructions(&mut self, session: Id) {
        if let Err(error) = self.release_instructions(session).await {
            self.instruction_releases.insert(session);
            self.snapshot
                .notices
                .push(format!("指令快照释放失败：{error}"));
        }
    }
    pub(crate) async fn prepare_restored_instructions(&mut self) -> Result<()> {
        let application = self.client.application();
        let cancel = application.cancellation();
        self.instructions_required =
            prepare(&application, false, Preparation::Probe, &cancel).await?;
        if !self.instructions_required {
            return Ok(());
        }
        let agents = self
            .snapshot
            .agents
            .values()
            .chain(
                self.snapshot
                    .subagents
                    .values()
                    .filter(|domain| !domain.read_only)
                    .map(|domain| &domain.agent),
            )
            .map(|agent| (agent.session, agent.clone()))
            .collect::<BTreeMap<_, _>>();
        self.restore_workspace_instructions(agents, &cancel).await
    }

    pub(crate) async fn freeze_instructions(
        &self,
        session: Id,
        workspace: &Path,
        cancel: &CancellationToken,
    ) -> Result<()> {
        if cancel.is_cancelled()
            || self.client.application().cancellation().is_cancelled()
        {
            return Err(Error::Cancelled);
        }
        if !self.instructions_required {
            return Ok(());
        }
        let scope = InstructionScope {
            workspace: workspace.to_path_buf().into(),
            active: workspace.to_path_buf().into(),
        };
        let result = prepare(
            &self.client.application(),
            true,
            Preparation::Freeze(session, scope),
            cancel,
        )
        .await;
        if matches!(&result, Ok(_) | Err(Error::WorkspaceUnavailable(_)))
            && (cancel.is_cancelled()
                || self.client.application().cancellation().is_cancelled())
        {
            return Err(Error::Cancelled);
        }
        result.map(|_| ())
    }

    pub(crate) async fn inherit_instructions(
        &self,
        session: Id,
        source: Id,
        cancel: &CancellationToken,
    ) -> Result<()> {
        if cancel.is_cancelled()
            || self.client.application().cancellation().is_cancelled()
        {
            return Err(Error::Cancelled);
        }
        if !self.instructions_required {
            return Ok(());
        }
        let application = self.client.application();
        prepare(
            &application,
            true,
            Preparation::Inherit(session, source),
            cancel,
        )
        .await?;
        if cancel.is_cancelled() || application.cancellation().is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
}
