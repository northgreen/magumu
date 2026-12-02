//! 有序checkpoint泵：写盘在Actor之外，取消/撤权和快照读取不等待存储
use crate::coordinator::{Engine, Input};
use crate::*;
use tokio::sync::{mpsc, oneshot};
pub(crate) type Confirmation = Box<dyn FnOnce(Option<Error>)>;
pub(crate) struct Batch {
    pub confirmations: Vec<Confirmation>,
    pub events: Vec<Event>,
}
pub(crate) struct Write {
    pub snapshot: Snapshot,
}
pub(crate) fn start(
    journal: crate::components::journal::JournalClient,
    reply: mpsc::Sender<Input>,
) -> (mpsc::UnboundedSender<Write>, tokio::task::JoinHandle<()>) {
    let (tx, mut rx) = mpsc::unbounded_channel::<Write>();
    let task = tokio::task::spawn_local(async move {
        let mut failure: Option<Error> = None;
        while let Some(write) = rx.recv().await {
            let sequence = write.snapshot.sequence;
            let result = if let Some(error) = &failure {
                Err(error.clone())
            } else {
                journal.append(&write.snapshot).await
            };
            if let Err(error) = &result {
                failure = Some(error.clone());
            }
            if reply
                .send(Input::Checkpoint { sequence, result })
                .await
                .is_err()
            {
                break;
            }
        }
    });
    (tx, task)
}
impl Engine {
    pub(crate) fn confirm_command(
        &mut self,
        kind: &'static str,
        reply: oneshot::Sender<Result<Id>>,
        result: Result<Id>,
    ) {
        self.confirmations.push(Box::new(move |error| {
            let result = error.map_or(result, Err);
            match &result {
                Ok(id) => tracing::info!(
                    event = "command_confirmed",
                    command = kind,
                    id,
                    "调度命令已持久化确认"
                ),
                Err(error) => tracing::warn!(
                    event = "command_rejected",
                    command = kind,
                    error_kind = error.kind(),
                    "调度命令被拒绝"
                ),
            };
            let _ = reply.send(result);
        }));
    }
    pub(crate) fn confirm<T: 'static>(
        &mut self,
        reply: oneshot::Sender<Result<T>>,
        result: Result<T>,
    ) {
        self.confirmations.push(Box::new(move |error| {
            let _ = reply.send(error.map_or(result, Err));
        }));
    }
    pub(crate) fn confirm_answer(
        &mut self,
        reply: oneshot::Sender<Result<crate::components::policy::Answer>>,
        answer: crate::components::policy::Answer,
    ) {
        self.confirm(reply, Ok(answer));
    }
    pub(crate) fn persist(&mut self) {
        if self.client.application().cancellation().is_cancelled()
            && self
                .journal
                .as_ref()
                .is_some_and(|journal| !journal.is_cleanup())
        {
            self.cancel_confirmations();
            return;
        }
        if let Some(error) = self.storage_error.clone() {
            self.checkpoints.clear();
            for confirmation in self.confirmations.drain(..) {
                confirmation(Some(error.clone()));
            }
            for event in self.outgoing.drain(..) {
                let _ = self.events.send(event);
            }
            return;
        }
        for snapshot in std::mem::take(&mut self.checkpoints) {
            let sequence = snapshot.sequence;
            let result =
                self.writer.as_ref().ok_or(Error::Interrupted).and_then(
                    |writer| {
                        writer.send(Write { snapshot }).map_err(|_| {
                            Error::Io("Journal提交任务已终止".into())
                        })
                    },
                );
            if let Err(error) = result {
                self.storage_failed(error);
                break;
            }
            self.commits.entry(sequence).or_insert_with(|| Batch {
                confirmations: vec![],
                events: vec![],
            });
        }
        if let Some((_, batch)) = self
            .commits
            .last_entry()
            .map(|entry| (*entry.key(), entry.into_mut()))
        {
            batch.confirmations.append(&mut self.confirmations);
            batch.events.append(&mut self.outgoing);
        } else {
            for confirmation in self.confirmations.drain(..) {
                confirmation(self.storage_error.clone());
            }
            for event in self.outgoing.drain(..) {
                let _ = self.events.send(event);
            }
        }
    }
    pub(crate) fn checkpoint(&mut self, sequence: u64, result: Result<()>) {
        if let Err(error) = result {
            self.storage_failed(error);
        }
        if let Some(batch) = self.commits.remove(&sequence) {
            for confirmation in batch.confirmations {
                confirmation(self.storage_error.clone());
            }
            for event in batch.events {
                let _ = self.events.send(event);
            }
        }
        if self.commits.is_empty() {
            let workers = std::mem::take(&mut self.deferred_workers);
            for event in workers {
                self.worker(event);
            }
        }
    }
    pub(crate) fn cancel_confirmations(&mut self) {
        for confirmation in self.confirmations.drain(..) {
            confirmation(Some(Error::Cancelled));
        }
        for batch in self.commits.values_mut() {
            for confirmation in batch.confirmations.drain(..) {
                confirmation(Some(Error::Cancelled));
            }
        }
        for event in std::mem::take(&mut self.deferred_workers) {
            if let crate::runner::WorkerEvent::Prepare { reply, .. } = event {
                let _ = reply.send(Err(Error::Cancelled));
                continue;
            }
            if let crate::runner::WorkerEvent::Authorize { reply, .. } = event {
                let _ = reply.send(Err(Error::Cancelled));
            }
        }
    }
    fn storage_failed(&mut self, error: Error) {
        if self.storage_error.is_some() {
            return;
        }
        tracing::error!(
            event = "journal_write_failed",
            error_kind = error.kind(),
            "业务Journal写入失败，停止新工作"
        );
        self.snapshot.notices.push(error.to_string());
        self.storage_error = Some(error);
        self.stopping = true;
        for control in self.controls.values_mut() {
            control.pause = false;
            control.handoff = None;
            control.cancel.cancel();
        }
    }
    pub(crate) fn admits(&self, command: &Command) -> bool {
        if self.commits.len() < 8 {
            return true;
        }
        match command {
            Command::SetYolo { enabled: false, .. }
            | Command::RevokeCapability { .. }
            | Command::ReplacePermissions { .. }
            | Command::RemoveApprovalRule { .. }
            | Command::ClearApprovalRules { .. } => true,
            Command::Cancel { .. }
            | Command::CancelCurrent { .. }
            | Command::Pause { .. }
            | Command::UnloadTool { .. }
            | Command::SetAgentEnabled { enabled: false, .. } => true,
            Command::Answer { answer, .. } => answer != "allow",
            Command::UpdateRole(role) => {
                self.snapshot.roles.get(&role.name).is_some_and(|old| {
                    (!role.write || old.write)
                        && (!role.execute || old.execute)
                        && (!role.manage || old.manage)
                        && role
                            .tools
                            .iter()
                            .all(|tool| old.tools.contains(tool))
                        && role
                            .capabilities
                            .iter()
                            .all(|name| old.capabilities.contains(name))
                })
            }
            _ => false,
        }
    }
}
