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
        let pending = self.snapshot.interjections.iter().any(|item| {
            item.run == Some(run) && !item.delivered && !item.withdrawn
        });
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
                let result = match self.controls.get_mut(&run) {
                    Some(control)
                        if valid
                            && !control.cancel.is_cancelled()
                            && !control.stop.is_cancelled()
                            && control.request.is_none() =>
                    {
                        if pending {
                            cancel.cancel();
                        }
                        control.request = Some(ActiveRequest {
                            lease,
                            index,
                            cancel,
                            interrupted: pending,
                        });
                        Ok(pending)
                    }
                    _ => Err(Error::Cancelled),
                };
                self.confirm(reply, result);
            }
            Operation::End {
                lease,
                index,
                reply,
            } => {
                let result = self
                    .controls
                    .get_mut(&run)
                    .and_then(|control| {
                        let active = control.request.as_ref()?;
                        (active.lease == lease && active.index == index).then(
                            || control.request.take().unwrap().interrupted,
                        )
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
}

#[cfg(test)]
#[path = "request_control_tests.rs"]
mod tests;
