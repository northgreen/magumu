//! 单次传输与观察泵共同排空；首事件锁存覆盖终态和下游拒绝。
use super::calibration::Sample;
use crate::projection::{PreparedInput, StreamEvent, StreamStop, Transport};
use crate::{Error, Result};
use composition_compat::portable::CallContext;
use magumu_agent::execution::CallFailure;
use magumu_agent::interfaces::ObserverClient;
use magumu_agent::model::{Finish, ModelEvent};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub(super) struct AttemptResult {
    pub result: Result<()>,
    pub observer_failure: Option<CallFailure>,
    pub published: bool,
    pub sample: Sample,
}
pub(super) async fn run(
    transport: &dyn Transport,
    request: PreparedInput,
    observer: &ObserverClient,
    context: &CallContext,
    cancel: &CancellationToken,
) -> AttemptResult {
    let (sender, receiver) = mpsc::channel(16);
    let operation = transport.generate(request, sender, cancel.clone());
    let pump = pump(receiver, observer, context, cancel);
    let (result, mut observed) = tokio::join!(operation, pump);
    if result.is_err() || observed.failure.is_some() {
        observed.sample.failed();
    }
    AttemptResult {
        result,
        observer_failure: observed.failure,
        published: observed.published,
        sample: observed.sample,
    }
}
struct Observed {
    published: bool,
    failure: Option<CallFailure>,
    sample: Sample,
}
async fn pump(
    mut receiver: mpsc::Receiver<StreamEvent>,
    observer: &ObserverClient,
    _context: &CallContext,
    cancel: &CancellationToken,
) -> Observed {
    let mut observed = Observed {
        published: false,
        failure: None,
        sample: Sample::default(),
    };
    let mut finish = None;
    let mut finished = false;
    let mut calls = false;
    while let Some(event) = receiver.recv().await {
        observed.published = true;
        observed.sample.event(&event);
        match event {
            StreamEvent::End(terminal) => {
                if finish.is_some() {
                    fail(
                        &mut observed,
                        cancel,
                        Error::Protocol("模型重复终态".into())
                            .into_call_failure(),
                    );
                    receiver.close();
                }
                finish = Some(terminal.into_core());
            }
            StreamEvent::Finished => finished = true,
            event => {
                calls |= matches!(event, StreamEvent::Call(_));
                if observed.failure.is_some() {
                    continue;
                }
                let result = match event.into_core() {
                    Ok(Some(event)) => emit(observer, event).await,
                    Ok(None) => Ok(()),
                    Err(error) => Err(error.into_call_failure()),
                };
                if let Err(error) = result {
                    fail(&mut observed, cancel, error);
                    receiver.close();
                }
            }
        }
    }
    if observed.failure.is_none() {
        let terminal = finish.or_else(|| {
            finished.then(|| {
                Finish::new(if calls {
                    StreamStop::ToolUse
                } else {
                    StreamStop::Stop
                })
            })
        });
        if let Some(terminal) = terminal
            && let Err(error) =
                emit(observer, ModelEvent::Finish(terminal)).await
        {
            fail(&mut observed, cancel, error);
        }
    }
    observed
}
async fn emit(
    observer: &ObserverClient,
    event: ModelEvent,
) -> std::result::Result<(), CallFailure> {
    observer.emit(event).await.map_err(CallFailure::managed)?
}
fn fail(
    observed: &mut Observed,
    cancel: &CancellationToken,
    error: CallFailure,
) {
    observed.failure.get_or_insert(error);
    cancel.cancel();
}
