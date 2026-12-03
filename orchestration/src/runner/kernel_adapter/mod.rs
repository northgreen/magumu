//! 原生业务适配：策略在外围，模型工具调度唯一归最小Loop。
pub(super) mod convert;
#[cfg(test)]
mod drain_tests;
mod facts;
mod failure;
pub(crate) mod identity;
mod model_bridge;
#[cfg(test)]
mod pairing_tests;
#[cfg(test)]
mod tests;
mod tools;
mod turns;

use super::{Prepared, Worker, WorkerEvent};
use crate::{Error, Result};
use composition_compat::portable::{CallContext, ServiceRef};
use magumu_agent as k;
use std::{cell::RefCell, rc::Rc};

struct Adapter {
    worker: Rc<Worker>,
    prepared: RefCell<Option<Rc<Prepared>>>,
    route: RefCell<turns::Route>,
    ledger: RefCell<facts::Ledger>,
    facts_gate: tokio::sync::Mutex<()>,
    failures: failure::Failures,
    model_error: RefCell<Option<Error>>,
    model_finish: RefCell<Option<crate::ModelFinish>>,
    timings: RefCell<
        std::collections::BTreeMap<k::InvocationId, super::tool_timing::Timing>,
    >,
}
impl Adapter {
    fn model_failure(&self, failure: &k::CallFailure) -> Error {
        self.model_error
            .borrow()
            .clone()
            .unwrap_or_else(|| self.failures.decode(failure))
    }
    fn prepared(&self) -> Result<Rc<Prepared>> {
        self.prepared
            .borrow()
            .clone()
            .ok_or_else(|| Error::Protocol("内核请求尚未准备".into()))
    }
    fn services(
        self: &Rc<Self>,
        ctx: &CallContext,
    ) -> composition_compat::Result<k::Services> {
        let state = self.clone();
        let turns = k::TurnSource(Rc::new(move |ctx, (cursor, _)| {
            let state = state.clone();
            Box::pin(async move {
                let result = state.next(&ctx, cursor).await;
                Ok(result.map_err(|error| state.failures.encode(error, None)))
            })
        }));
        let state = self.clone();
        let record = Rc::new(move |_, fact| {
            let state = state.clone();
            Box::pin(async move { Ok(state.record(fact).await) })
                as composition_compat::LocalFuture<_>
        });
        let state = self.clone();
        let confirm = Rc::new(move |_, sequence| {
            let state = state.clone();
            Box::pin(async move { Ok(state.confirm(sequence).await) })
                as composition_compat::LocalFuture<_>
        });
        let state = self.clone();
        let events = k::Events(Rc::new(move |_, event| {
            let state = state.clone();
            Box::pin(async move {
                let result = state.event(event).await;
                Ok(result.map_err(|error| state.failures.encode(error, None)))
            })
        }));
        Ok(k::Services {
            turns: ServiceRef::new(ctx.publish(Rc::new(turns))?)?,
            facts: ServiceRef::new(
                ctx.publish(Rc::new(k::Facts { record, confirm }))?,
            )?,
            events: ServiceRef::new(ctx.publish(Rc::new(events))?)?,
        })
    }
    async fn event(&self, event: k::Event) -> Result<()> {
        let worker = &self.worker;
        let event = match event {
            k::Event::Delta { text, .. } => WorkerEvent::Delta {
                run: worker.run,
                text,
            },
            k::Event::Progress {
                invocation,
                message,
            } => WorkerEvent::Progress {
                run: worker.run,
                call: invocation.0,
                text: message,
            },
            k::Event::Waiting { phase, .. } => WorkerEvent::Phase {
                run: worker.run,
                state: if phase == "tools" {
                    crate::RunState::ExecutingTools
                } else {
                    crate::RunState::Generating
                },
            },
        };
        worker.send(event).await
    }
}

pub(super) async fn run(worker: Rc<Worker>) -> Result<()> {
    let application = worker.client.application();
    let scope = application
        .scope("orchestration.kernel_adapter", vec![])
        .await
        .map_err(convert::bridge)?;
    let context = CallContext::local(
        scope.context(),
        scope.context(),
        application.executor(),
    );
    let adapter = Rc::new(Adapter {
        route: RefCell::new(turns::Route::new(worker.max_steps)),
        ledger: RefCell::new(facts::Ledger::new(&worker)),
        facts_gate: tokio::sync::Mutex::new(()),
        prepared: RefCell::new(None),
        failures: Default::default(),
        model_error: RefCell::new(None),
        model_finish: RefCell::new(None),
        timings: RefCell::new(Default::default()),
        worker: worker.clone(),
    });
    let result = async {
        let services = adapter.services(&context).map_err(convert::bridge)?;
        let signal = k::Signal {
            stop: worker.stop.clone(),
            cancel: worker.cancel.clone(),
        };
        let control = k::Control {
            signal: ServiceRef::new(
                context.publish(Rc::new(signal)).map_err(convert::bridge)?,
            )
            .map_err(convert::bridge)?,
        };
        let object = context
            .publish(Rc::new(k::Loop::new(application.clone())))
            .map_err(convert::bridge)?;
        let client = k::LoopClient::new(object, context.clone())
            .map_err(convert::bridge)?;
        let outcome = client
            .run(
                k::Input {
                    execution: identity::execution(worker.run),
                },
                services,
                control,
            )
            .await
            .map_err(convert::bridge)?;
        match outcome {
            k::Outcome::Completed => Ok(()),
            k::Outcome::Stopped | k::Outcome::Cancelled => {
                Err(Error::Cancelled)
            }
            k::Outcome::Failed(error) => {
                let error = if error.domain == "agent.kernel"
                    && error.kind != k::FailureKind::Storage
                {
                    adapter.model_failure(&error)
                } else {
                    adapter.failures.decode(&error)
                };
                Err(error)
            }
        }
    }
    .await;
    let closed = scope.close().await.map_err(convert::bridge);
    result.and(closed)
}
