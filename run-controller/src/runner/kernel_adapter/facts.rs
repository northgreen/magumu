//! 事实签发与Actor检查点确认；发送队列只表示接收。
use super::*;
use magumu_agent::facts::*;
use tokio::sync::oneshot;

#[cfg(test)]
thread_local! {
    pub(super) static CONFIRMED: RefCell<Vec<(Sequence, u8)>> =
        const { RefCell::new(Vec::new()) };
}

struct Entry {
    fact: Fact,
    sequence: Sequence,
    confirmed: bool,
}
pub(super) struct Ledger {
    owner: String,
    execution: k::ExecutionId,
    entries: Vec<Entry>,
    failure: Option<k::CallFailure>,
}
impl Ledger {
    pub fn new(worker: &Worker) -> Self {
        Self {
            owner: identity::owner(worker.run, worker.lease),
            execution: identity::execution(worker.run),
            entries: vec![],
            failure: None,
        }
    }
    fn check(&self, sequence: &Sequence) -> k::CallResult<usize> {
        if sequence.owner_epoch != self.owner
            || sequence.execution != self.execution
        {
            return Err(invalid(k::FailureKind::Ownership, "sequence_owner"));
        }
        self.entries
            .iter()
            .position(|entry| &entry.sequence == sequence)
            .ok_or_else(|| {
                invalid(k::FailureKind::UnknownSequence, "unknown_sequence")
            })
    }
}
fn invalid(kind: k::FailureKind, code: &str) -> k::CallFailure {
    k::CallFailure::kernel(kind, code, "外围事实所有者拒绝该签发/确认")
}
fn kind(body: &FactBody) -> u8 {
    match body {
        FactBody::RequestPrepared(_) => 0,
        FactBody::ModelCompleted(_) => 1,
        FactBody::ToolBatchCompleted(_) => 2,
        FactBody::Drained(_) => 3,
    }
}
impl Adapter {
    pub(super) async fn record(&self, fact: Fact) -> k::CallResult<Sequence> {
        let _record = self.facts_gate.lock().await;
        {
            let ledger = self.ledger.borrow();
            if fact.execution != ledger.execution {
                return Err(invalid(k::FailureKind::Ownership, "fact_owner"));
            }
            if let Some(previous) = ledger.entries.iter().find(|entry| {
                entry.fact.turn == fact.turn
                    && kind(&entry.fact.body) == kind(&fact.body)
            }) {
                return if previous.fact == fact {
                    Ok(previous.sequence.clone())
                } else {
                    Err(invalid(k::FailureKind::Conflict, "fact_conflict"))
                };
            }
            if let Some(failure) = &ledger.failure {
                return Err(failure.clone());
            }
        }
        self.project(&fact.body)
            .await
            .map_err(|error| self.failures.encode(error, None))?;
        let mut ledger = self.ledger.borrow_mut();
        let sequence = Sequence {
            owner_epoch: ledger.owner.clone(),
            execution: ledger.execution.clone(),
            ordinal: ledger.entries.len() as u64 + 1,
        };
        ledger.entries.push(Entry {
            fact,
            sequence: sequence.clone(),
            confirmed: false,
        });
        Ok(sequence)
    }
    pub(super) async fn confirm(
        &self,
        sequence: Sequence,
    ) -> k::CallResult<Receipt> {
        let index = {
            let ledger = self.ledger.borrow();
            let index = ledger.check(&sequence)?;
            if ledger.entries[index].confirmed {
                return Ok(Receipt {
                    confirmed: sequence,
                });
            }
            if let Some(failure) = &ledger.failure {
                return Err(failure.clone());
            }
            index
        };
        let result = self.barrier(sequence.clone()).await;
        match result {
            Ok(confirmed) => {
                for entry in &mut self.ledger.borrow_mut().entries[..=index] {
                    entry.confirmed = true;
                }
                #[cfg(test)]
                CONFIRMED.with(|values| {
                    values.borrow_mut().push((
                        confirmed.clone(),
                        kind(&self.ledger.borrow().entries[index].fact.body),
                    ))
                });
                tracing::debug!(
                    event = "kernel_fact_confirmed",
                    run = self.worker.run,
                    ordinal = sequence.ordinal,
                    fact_kind =
                        kind(&self.ledger.borrow().entries[index].fact.body),
                    "原生Loop事实已通过Actor检查点",
                );
                Ok(Receipt { confirmed })
            }
            Err(error) => {
                let mut failure = self.failures.encode(error, None);
                failure.kind = k::FailureKind::Storage;
                let failure = sequence.annotate(failure);
                self.ledger.borrow_mut().failure = Some(failure.clone());
                Err(failure)
            }
        }
    }
    async fn barrier(&self, sequence: Sequence) -> Result<Sequence> {
        let (reply, done) = oneshot::channel();
        self.worker
            .send(WorkerEvent::CheckpointBarrier {
                run: self.worker.run,
                lease: self.worker.lease,
                sequence,
                reply,
            })
            .await?;
        done.await.map_err(|_| Error::Interrupted)?
    }
    async fn project(&self, body: &FactBody) -> Result<()> {
        match body {
            FactBody::RequestPrepared(request) => {
                let prepared = self.prepared()?;
                let expected =
                    convert::request(request.id.clone(), &prepared.request)?;
                if request != &expected {
                    return Err(Error::Protocol(
                        "请求事实与冻结业务请求失配".into(),
                    ));
                }
                let parent = self.route.borrow().parent;
                self.worker.record_request(&prepared, parent).await
            }
            FactBody::ModelCompleted(model) => self.project_model(model).await,
            FactBody::ToolBatchCompleted(batch) => {
                if batch.calls.len() != batch.replies.len() {
                    return Err(Error::Protocol("工具批次回执数量失配".into()));
                }
                for (call, reply) in batch.calls.iter().zip(&batch.replies) {
                    if call.id != reply.invocation {
                        return Err(Error::Protocol("工具回执身份失配".into()));
                    }
                    let result = match &reply.output {
                        Ok(value) => convert::old_output(value.clone()),
                        Err(error) => Err(self.model_failure(error)),
                    };
                    let call = convert::old_call(call)?;
                    let mut timing = self
                        .timings
                        .borrow_mut()
                        .remove(&reply.invocation)
                        .unwrap_or_else(|| {
                            super::super::tool_timing::Timing::disabled()
                        });
                    let status = super::super::tool_timing::outcome(&result);
                    let recorded =
                        self.worker.record_result(call, result, &timing).await;
                    timing.finish(if recorded.is_ok() {
                        status
                    } else {
                        super::super::tool_timing::outcome(&recorded)
                    });
                    recorded?;
                }
                Ok(())
            }
            // Done仍由资源scope和外层scope清理完成后的唯一入口发布。
            FactBody::Drained(_) => Ok(()),
        }
    }
    async fn project_model(&self, model: &ModelCompleted) -> Result<()> {
        let worker = &self.worker;
        let request = crate::request_control::Identity {
            lease: worker.lease,
            index: self.prepared()?.request_index,
        };
        let finish =
            self.model_finish.borrow().clone().or_else(|| {
                model.message.finish.as_ref().map(convert::old_finish)
            });
        if let Some(finish) = &finish {
            worker
                .send(WorkerEvent::Finish {
                    run: worker.run,
                    request,
                    finish: finish.clone(),
                })
                .await?;
        }
        // 失败保留已接受正文、调用和重放；无输出失败仅记录请求错误，
        // 避免透明故障转移把空助手消息加入下一目标的冻结输入。
        let has_payload = !model.message.text.is_empty()
            || !model.message.content.is_empty()
            || !model.message.calls.is_empty()
            || model.message.replay.is_some();
        if model.failure.is_none() || has_payload {
            worker
                .send(WorkerEvent::Messages {
                    run: worker.run,
                    messages: vec![crate::Message {
                        blocks: model
                            .message
                            .content
                            .iter()
                            .cloned()
                            .map(convert::old_block)
                            .collect::<Result<_>>()?,
                        replay: model
                            .message
                            .replay
                            .as_ref()
                            .map(convert::old_replay)
                            .transpose()?,
                        recorded_at_ms: None,
                        run: Some(worker.run),
                        finish,
                        role: model.message.role.clone(),
                        content: model.message.text.clone(),
                        calls: model
                            .message
                            .calls
                            .iter()
                            .map(convert::old_call)
                            .collect::<Result<_>>()?,
                        call_id: None,
                    }],
                })
                .await?;
        }
        if let Some(error) = &model.failure {
            worker
                .send(WorkerEvent::RequestFailed {
                    run: worker.run,
                    request,
                    error: self.model_failure(error),
                })
                .await?;
        }
        Ok(())
    }
}
