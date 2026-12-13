//! Actor独占当前模型请求的取消登记；Run取消和工具取消继续使用原信号。
use crate::{Error, Id, Result, coordinator::Engine};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// 请求结算固定到原Run租约及请求序号，旧帧可以修正原记录。
#[derive(Clone, Copy)]
pub(crate) struct Identity {
    pub lease: u64,
    pub index: usize,
}

/// 只标识已登记请求，旧回执不能清除后续请求。
pub(crate) struct ActiveRequest {
    pub lease: u64,
    pub index: usize,
    pub cancel: CancellationToken,
    pub interrupted: bool,
}

/// Run 私有候选，失败及取消随请求释放；检视只读取会话已发布投影。
pub(crate) struct PendingContext {
    pub session: Id,
    pub revision: u64,
    pub epoch: u64,
    pub materialization: Option<Box<crate::ContextMaterialization>>,
}

pub(crate) enum Operation {
    Begin {
        lease: u64,
        index: usize,
        cancel: CancellationToken,
        reply: oneshot::Sender<Result<bool>>,
    },
    End {
        lease: u64,
        index: usize,
        reply: oneshot::Sender<Result<bool>>,
    },
    /// 普通会话自然结束前，和插话入队在同一Actor上排序。
    Pending {
        reply: oneshot::Sender<Result<bool>>,
    },
}

impl Engine {
    pub(crate) fn valid_request(&self, run: Id, request: Identity) -> bool {
        self.snapshot.runs.get(&run).is_some_and(|record| {
            record.lease == request.lease
                && request.index < record.requests.len()
        })
    }
    pub(crate) fn request_control(&mut self, run: Id, operation: Operation) {
        let interjections = self.snapshot.interjections.iter().any(|item| {
            item.run == Some(run) && !item.delivered && !item.withdrawn
        });
        let mail = self.pending_mail(run);
        let pending = interjections || !mail.is_empty();
        match operation {
            Operation::Begin {
                lease,
                index,
                cancel,
                reply,
            } => {
                let valid =
                    self.snapshot.runs.get(&run).is_some_and(|record| {
                        record.lease == lease
                            && index.checked_add(1)
                                == Some(record.requests.len())
                    });
                let result = (|| {
                    let control =
                        self.controls.get(&run).ok_or(Error::Cancelled)?;
                    if !valid
                        || control.cancel.is_cancelled()
                        || control.stop.is_cancelled()
                        || cancel.is_cancelled()
                        || control.request.is_some()
                    {
                        return Err(Error::Cancelled);
                    }
                    let agent = self.snapshot.runs[&run].agent;
                    self.ensure_workspace_available(agent)?;
                    let pending = interjections
                        || mail.iter().any(|id| !control.mail.contains(id));
                    // 已准入表示宿主允许开始请求；供应商接收情况由传输层记录。
                    // 发布与登记在同一Actor操作内完成，后续超时仍保留重试快照。
                    self.admit_request_context(run)?;
                    if pending {
                        cancel.cancel();
                    } else {
                        self.admit_mail(run, Some(index));
                        self.admit_workspace_recovery(run);
                    }
                    self.controls.get_mut(&run).unwrap().request =
                        Some(ActiveRequest {
                            lease,
                            index,
                            cancel,
                            interrupted: pending,
                        });
                    Ok(pending)
                })();
                self.confirm(reply, result);
            }
            Operation::End {
                lease,
                index,
                reply,
            } => {
                let result =
                    self.controls
                        .get_mut(&run)
                        .and_then(|control| {
                            let active = control.request.as_ref()?;
                            (active.lease == lease && active.index == index)
                                .then(|| {
                                    control.context_materialization = None;
                                    control.request.take().unwrap().interrupted
                                })
                        })
                        .ok_or_else(|| {
                            Error::Protocol("模型请求结束回执身份失配".into())
                        });
                self.confirm(reply, result);
            }
            Operation::Pending { reply } => {
                let result = if let Some(control) = self.controls.get_mut(&run)
                {
                    if !pending {
                        // 许可与输入归属在同一Actor操作内冻结，Done仍等待真实排空。
                        control.input_closed = true;
                    }
                    Ok(pending)
                } else {
                    Err(Error::Cancelled)
                };
                self.confirm(reply, result);
            }
        }
    }

    fn admit_request_context(&mut self, run: Id) -> Result<()> {
        let control = self.controls.get_mut(&run).ok_or(Error::Cancelled)?;
        let Some(pending) = control.context_materialization.as_ref() else {
            return Ok(());
        };
        let state = self
            .snapshot
            .sessions
            .get_mut(&pending.session)
            .ok_or(Error::Cancelled)?;
        if state.context_revision != pending.revision {
            return Err(Error::Conflict {
                expected: pending.revision,
                actual: state.context_revision,
            });
        }
        if state.recovery.materialization_epoch != pending.epoch {
            return Err(Error::Conflict {
                expected: pending.epoch,
                actual: state.recovery.materialization_epoch,
            });
        }
        let pending = control.context_materialization.take().unwrap();
        if let Some(mut candidate) = pending.materialization {
            candidate.last_used_ms = crate::now_ms();
            state.recovery.materialization_epoch = candidate.epoch;
            state.recovery.materialized = Some(*candidate);
        } else {
            state.recovery.materialized = None;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "request_context_tests.rs"]
mod context_tests;
#[cfg(test)]
#[path = "request_control_tests.rs"]
mod tests;
