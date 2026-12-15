//! 有序checkpoint泵：写盘在Actor之外，取消/撤权和快照读取不等待存储
use crate::coordinator::{Engine, Input};
use crate::*;
use tokio::sync::{mpsc, oneshot};
mod diagnostics;
pub(crate) use diagnostics::Timing;
pub(crate) use diagnostics::enabled as timing_enabled;
pub(crate) use diagnostics::gate as observe_gate;
#[cfg(test)]
mod tests;
pub(crate) type Confirmation = Box<dyn FnOnce(Option<Error>)>;
pub(crate) struct Batch {
    timing: Option<Timing>,
    pub confirmations: Vec<Confirmation>,
    pub events: Vec<Event>,
}
pub(crate) struct Write {
    timing: Option<Timing>,
    sequence: u64,
    snapshot: Result<Snapshot>,
}
pub(crate) fn start(
    journal: crate::components::journal::JournalClient,
    reply: mpsc::Sender<Input>,
) -> (mpsc::UnboundedSender<Write>, tokio::task::JoinHandle<()>) {
    let (tx, mut rx) = mpsc::unbounded_channel::<Write>();
    let task = tokio::task::spawn_local(async move {
        let mut failure: Option<Error> = None;
        while let Some(write) = rx.recv().await {
            let sequence = write.sequence;
            if let Some(timing) = &write.timing {
                timing.record("queue_wait", "received", None, rx.len());
            }
            let result = match (failure.as_ref(), write.snapshot) {
                (Some(error), _) => Err(error.clone()),
                (None, Err(error)) => Err(error),
                (None, Ok(snapshot)) => {
                    let append = write
                        .timing
                        .as_ref()
                        .and_then(|_| Timing::new(sequence, "append_wall"));
                    let result = journal.append_owned(snapshot).await;
                    if let Some(append) = append {
                        append.finish("completed", result.as_ref().err());
                    }
                    result
                }
            };
            let error = write
                .timing
                .as_ref()
                .and_then(|_| result.as_ref().err().cloned());
            if let Err(error) = &result {
                failure = Some(error.clone());
            }
            let sent = reply
                .send(Input::Checkpoint { sequence, result })
                .await
                .is_ok();
            if let Some(timing) = write.timing {
                let outcome =
                    if sent { "ack_enqueued" } else { "reply_closed" };
                timing.finish(outcome, error.as_ref());
            }
            if !sent {
                break;
            }
        }
    });
    (tx, task)
}
impl Engine {
    /// Actor接收屏障后继续泵送消息，确认由真实Journal回执完成。
    pub(crate) fn worker_checkpoint_barrier(
        &mut self,
        run: Id,
        lease: u64,
        sequence: magumu_agent::facts::Sequence,
        reply: oneshot::Sender<Result<magumu_agent::facts::Sequence>>,
    ) {
        use crate::runner::worker::kernel_adapter::identity;
        let valid = self.snapshot.runs.get(&run).is_some_and(|record| {
            record.lease == lease
                && sequence.execution == identity::execution(run)
                && sequence.owner_epoch == identity::owner(run, lease)
                && sequence.ordinal > 0
        });
        let result = if valid && self.controls.contains_key(&run) {
            Ok(sequence)
        } else {
            Err(Error::Protocol("事实屏障的Run/租约/所有者失配".into()))
        };
        self.confirm(reply, result);
    }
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
        if !self.checkpoints.is_empty() {
            self.checkpoints.clear();
            let sequence = self.snapshot.sequence;
            // 登记失败也经同一队列确认，先前已受理的提交保留各自的回执。
            let snapshot =
                crate::journal::register_appended_sources(&mut self.snapshot)
                    .map(|()| {
                        let timing = Timing::new(sequence, "snapshot_clone");
                        let snapshot = self.snapshot.clone();
                        if let Some(timing) = timing {
                            timing.finish("returned", None);
                        }
                        snapshot
                    });
            let timing = Timing::new(sequence, "submit_to_confirmation");
            let writer_timing = timing.as_ref().map(|time| time.fork("writer"));
            if let Some(timing) = &timing {
                timing.record("submit", "enqueuing", None, self.commits.len());
            }
            let result = self
                .writer
                .as_ref()
                .ok_or(Error::Interrupted)
                .and_then(|writer| {
                    writer
                        .send(Write {
                            timing: writer_timing,
                            sequence,
                            snapshot,
                        })
                        .map_err(|_| Error::Io("Journal提交任务已终止".into()))
                });
            if let Err(error) = result {
                if let Some(timing) = timing {
                    timing.finish("submit_failed", Some(&error));
                }
                self.storage_failed(error);
            } else {
                self.commits.entry(sequence).or_insert_with(|| Batch {
                    timing,
                    confirmations: vec![],
                    events: vec![],
                });
            }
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
        if let Some(timing) = self
            .commits
            .get_mut(&sequence)
            .and_then(|batch| batch.timing.take())
        {
            timing.finish("confirmation_received", result.as_ref().err());
        }
        let confirmation_error = match result {
            Ok(()) => None,
            Err(error) => {
                self.storage_failed(error);
                self.storage_error.clone()
            }
        };
        if let Some(batch) = self.commits.remove(&sequence) {
            for confirmation in batch.confirmations {
                confirmation(confirmation_error.clone());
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
            if let Some(timing) = &batch.timing {
                timing.record(
                    "confirmations_cancelled",
                    "cancelled",
                    Some(&Error::Cancelled),
                    0,
                );
            }
            for confirmation in batch.confirmations.drain(..) {
                confirmation(Some(Error::Cancelled));
            }
        }
        for event in std::mem::take(&mut self.deferred_workers) {
            match event {
                crate::runner::WorkerEvent::Prepare { reply, .. } => {
                    let _ = reply.send(Err(Error::Cancelled));
                }
                crate::runner::WorkerEvent::Authorize { reply, .. } => {
                    let _ = reply.send(Err(Error::Cancelled));
                }
                crate::runner::WorkerEvent::Summary { reply, .. } => {
                    let _ = reply.send(Err(Error::Cancelled));
                }
                _ => {}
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
            Command::RestartAgent { .. } | Command::DestroyAgent { .. } => true,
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
