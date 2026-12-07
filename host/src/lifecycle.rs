//! 局部生命周期观察；通知负责唤醒，core快照负责确认。
use composition_compat::{Error, Result};
use composition_core::{FiberId, FiberState, Runtime};

pub(crate) async fn wait_active(runtime: &Runtime, id: FiberId) -> Result<()> {
    let mut changes = runtime.subscribe_lifecycle();
    loop {
        let snapshot = runtime.status().await?;
        let status = snapshot.get(id).ok_or(Error::Closed)?;
        match status.state {
            FiberState::Active => return Ok(()),
            FiberState::Failed | FiberState::Faulted => {
                return Err(Error::Core(
                    status.error.as_deref().cloned().unwrap_or_else(|| {
                        composition_core::Error::ActivationFailed(
                            status.name.clone(),
                        )
                    }),
                ));
            }
            _ => {}
        }
        changes
            .changed()
            .await
            .map_err(|_| Error::Core(composition_core::Error::RuntimeClosed))?;
    }
}

pub(crate) async fn retire(runtime: &Runtime, id: FiberId) -> Result<()> {
    let mut changes = runtime.subscribe_lifecycle();
    match runtime.retire(id).await {
        Ok(()) => {}
        Err(composition_core::Error::UnknownFiber(_)) => return Ok(()),
        Err(error) => return Err(Error::Core(error)),
    }
    loop {
        let snapshot = runtime.status().await?;
        let Some(status) = snapshot.get(id) else {
            return Ok(());
        };
        if snapshot.fibers.iter().any(|fiber| {
            fiber.state == FiberState::Faulted
                && super::owns(&snapshot, id, fiber.id)
        }) {
            return Err(Error::Core(composition_core::Error::Faulted(
                snapshot,
            )));
        }
        if status.retired
            && matches!(status.state, FiberState::Inactive | FiberState::Failed)
            && status.pending_effects == 0
        {
            match runtime.remove_tree(id).await {
                Ok(()) => return Ok(()),
                Err(
                    composition_core::Error::NotRemovable(_)
                    | composition_core::Error::UnknownFiber(_),
                ) => {}
                Err(error) => return Err(Error::Core(error)),
            }
        }
        changes
            .changed()
            .await
            .map_err(|_| Error::Core(composition_core::Error::RuntimeClosed))?;
    }
}
