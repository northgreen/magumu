//! Session queries for the ordinary TUI refresh and explicit message reads.
use crate::{Id, Message, Result, Run, Snapshot};
use composition_compat::{GuestContext, component_interface};
use futures_util::future::LocalBoxFuture;

/// Companion contract of the trusted coordinator, for the built-in TUI.
pub const INTERFACE: &str = "agent.tui_refresh/v2";

/// Runtime-owned provider of the TUI projection.
pub trait Backend {
    /// Read display state, preserving message positions and tool headers.
    fn refresh(
        &self,
        caller: GuestContext,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Snapshot>>>;
    /// Read one complete Run at the displayed sequence with the caller's grant.
    fn run(
        &self,
        caller: GuestContext,
        sequence: u64,
        id: Id,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Run>>>;
    /// Read original messages for an explicit content request at this revision.
    fn messages(
        &self,
        sequence: u64,
        agent: Id,
        offset: usize,
        limit: usize,
    ) -> LocalBoxFuture<'_, Result<Vec<Message>>>;
}

/// Managed read-only companion to the coordinator.
pub struct TuiRefresh(std::rc::Rc<dyn Backend>);

impl TuiRefresh {
    /// Bind the runtime read backend.
    pub fn new(backend: std::rc::Rc<dyn Backend>) -> Self {
        Self(backend)
    }
}

#[component_interface(namespace = "agent", name = "tui_refresh", version = 2)]
impl TuiRefresh {
    /// Return display state. Run prompts and confirmed paged text are omitted
    /// from the refresh when their exact readers can supply them.
    pub async fn refresh(
        &self,
        caller: GuestContext,
    ) -> composition_compat::Result<Result<Snapshot>> {
        self.0.refresh(caller).await
    }

    /// Return the complete Run, including its prompt and request records.
    pub async fn run(
        &self,
        caller: GuestContext,
        sequence: u64,
        id: Id,
    ) -> composition_compat::Result<Result<Run>> {
        self.0.run(caller, sequence, id).await
    }

    /// Return exact messages at their original positions.
    pub async fn messages(
        &self,
        sequence: u64,
        agent: Id,
        offset: usize,
        limit: usize,
    ) -> composition_compat::Result<Result<Vec<Message>>> {
        Ok(self.0.messages(sequence, agent, offset, limit).await)
    }
}
