//! 原生业务适配：策略在外围，模型工具调度唯一归最小Loop。
mod contracts;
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
mod turn_dispatch;
mod turns;

use super::{Prepared, Worker, WorkerEvent};
use crate::{Error, Result};
use composition_compat::ComponentValue;
use composition_compat::portable::{CallContext, ServiceRef};
use contracts::PublishedContracts;
use magumu_agent as k;
use std::{cell::RefCell, rc::Rc};

struct Adapter {
    contracts: PublishedContracts,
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
            turns: turn_dispatch::publish(self.clone(), ctx)?,
            facts: ServiceRef::new(ctx.publish_prepared(
                Rc::new(k::Facts { record, confirm }),
                &self.contracts.facts,
            )?)?,
            events: ServiceRef::new(
                ctx.publish_prepared(Rc::new(events), &self.contracts.events)?,
            )?,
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
    // 只生成有限静态描述；接受后的计算由应用预算和外层Run调用保活。
    // 在创建子Scope前准备，失败时无需回收尚未创建的Scope。
    let contracts = application
        .compute()
        .run(0, PublishedContracts::new)
        .await
        .map_err(crate::compute_error::map)?
        .map_err(convert::bridge)?;
    let scope = application
        .scope("run_controller.kernel_adapter", vec![])
        .await
        .map_err(convert::bridge)?;
    let context = CallContext::local(
        scope.context(),
        scope.context(),
        application.executor(),
    );
    let adapter = Rc::new(Adapter {
        contracts,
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
                context
                    .publish_prepared(
                        Rc::new(signal),
                        &adapter.contracts.signal,
                    )
                    .map_err(convert::bridge)?,
            )
            .map_err(convert::bridge)?,
        };
        let input = k::Input {
            execution: identity::execution(worker.run),
        };
        let outcome = execute_kernel(
            &application,
            scope.context(),
            worker.agent.id,
            worker.client.clone(),
            input,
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

/// 多个Agent共享固定工作域；回调继续回到原业务状态所有者。
async fn execute_kernel(
    application: &composition_host::Application,
    parent: composition_compat::GuestContext,
    agent: crate::Id,
    client: crate::coordinator::ActorClient,
    input: k::Input,
    services: k::Services,
    control: k::Control,
) -> composition_compat::Result<k::Outcome> {
    let Some(domains) = application.workers() else {
        let context =
            CallContext::local(parent.clone(), parent, application.executor());
        let object =
            context.publish(Rc::new(k::Loop::new(application.clone())))?;
        return k::LoopClient::new(object, context)?
            .run(input, services, control)
            .await;
    };
    if domains.is_empty() {
        return Err(composition_compat::Error::Closed);
    }
    // 亲和分片与Agent数量独立，同一主体的后续Run复用所属域。
    let domain = &domains[client.execution_domain(agent, domains.len())];
    // 共享能力只携带代理；独占执行身份和应用标签另计堆容量。
    let payload_bytes = std::mem::size_of::<DomainRun>()
        .saturating_add(input.execution.0.capacity())
        .saturating_add(application.instance_id().len());
    let invocation = DomainRun {
        domain: domain.id().get(),
        host: application.execution_handle()?,
        parent: parent.clone(),
        agent,
        input,
        services,
        control,
    };
    let value = parent
        .execute_sized(domain.dispatcher(), payload_bytes, move |executor| {
            Box::pin(invocation.execute(executor))
        })
        .await?;
    k::Outcome::from_value(value)
}

/// 拥有型跨域输入；本地客户端和业务可变状态留在原协调域。
struct DomainRun {
    domain: u64,
    host: composition_host::ExecutionHandle,
    parent: composition_compat::GuestContext,
    agent: crate::Id,
    input: k::Input,
    services: k::Services,
    control: k::Control,
}
impl DomainRun {
    async fn execute(
        self,
        executor: composition_compat::LocalExecutor,
    ) -> composition_compat::Result<composition_compat::Effect> {
        tracing::debug!(
            event = "agent_execution_domain",
            agent = self.agent,
            domain = self.domain,
            thread = ?std::thread::current().id(),
            "Agent任务进入共享工作域"
        );
        let local = self.host.local(executor.clone());
        let call =
            CallContext::local(self.parent.clone(), self.parent, executor);
        let object = call.publish(Rc::new(k::Loop::in_domain(local)))?;
        let outcome = k::LoopClient::new(object, call)?
            .run(self.input, self.services, self.control)
            .await?;
        Ok(composition_compat::Effect::read(outcome.into_value()?))
    }
}
