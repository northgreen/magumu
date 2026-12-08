use composition_compat::Data;
use composition_compat::portable::{CallContext, ServiceRef};
use composition_host::{Application, Scope};
use magumu_agent::content::{Call, ToolOutput};
use magumu_agent::facts::Fact;
use magumu_agent::model::ToolDefinition;
use magumu_agent::model::{Finish, ModelEvent, Request, Thinking};
use magumu_agent::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct Harness {
    pub application: Application,
    pub owner: Scope,
    pub context: CallContext,
    pub signal: Rc<Signal>,
    pub memory: MemorySession,
    pub services: Services,
    pub input: Input,
    pub control: Control,
}
impl Harness {
    pub async fn new(
        execution: ExecutionId,
        make: impl FnOnce(&CallContext) -> PreparedTurn,
        events: Events,
    ) -> Self {
        let application = Application::new();
        application.start().await.unwrap();
        let owner = application.scope("kernel.test", vec![]).await.unwrap();
        let context = CallContext::local(
            owner.context(),
            owner.context(),
            application.executor(),
        );
        let turn = make(&context);
        let memory = MemorySession::new(execution.clone(), turn);
        let (turns, facts) = memory.publish(&context, &owner).await.unwrap();
        let events =
            ServiceRef::new(context.publish(Rc::new(events)).unwrap()).unwrap();
        let signal = Rc::new(Signal::default());
        let control = Control {
            signal: ServiceRef::new(context.publish(signal.clone()).unwrap())
                .unwrap(),
        };
        Self {
            application,
            owner,
            context,
            signal,
            memory,
            services: Services {
                turns,
                facts,
                events,
            },
            input: Input { execution },
            control,
        }
    }
    pub async fn run(&self) -> Outcome {
        let object = self
            .context
            .publish(Rc::new(Loop::new(self.application.clone())))
            .unwrap();
        LoopClient::new(object, self.context.clone())
            .unwrap()
            .run(
                self.input.clone(),
                self.services.clone(),
                self.control.clone(),
            )
            .await
            .unwrap()
    }
    pub fn facts(&self) -> Vec<Fact> {
        self.memory.snapshot()
    }
    pub async fn close(self) {
        self.owner.close().await.unwrap();
        self.application.shutdown().await.unwrap();
        assert_eq!(self.application.executor().live_endpoints(), 0);
    }
}
pub fn quiet_events() -> Events {
    Events(Rc::new(|_, _| Box::pin(async { Ok(Ok(())) })))
}
pub fn turn(
    ctx: &CallContext,
    model: Model,
    bindings: Vec<ToolBinding>,
    serial: bool,
) -> PreparedTurn {
    PreparedTurn {
        request: Request {
            id: "property-request".into(),
            messages: vec![],
            tools: bindings
                .iter()
                .map(|tool| tool.definition.clone())
                .collect(),
            thinking: Thinking::Off,
            output_limit: None,
            cache_key: None,
        },
        model: ServiceRef::new(ctx.publish(Rc::new(model)).unwrap()).unwrap(),
        tools: bindings,
        serial,
    }
}
pub fn scripted_model(calls: Vec<Call>, text: String) -> Model {
    Model(Rc::new(move |ctx, (request, observer, _)| {
        let calls = if request
            .messages
            .last()
            .is_some_and(|message| message.role == "tool")
        {
            vec![]
        } else {
            calls.clone()
        };
        let text = text.clone();
        Box::pin(async move {
            let observer = ObserverClient::new(observer.object, ctx)?;
            if let Err(error) = observer.emit(ModelEvent::Delta(text)).await? {
                return Ok(Err(error));
            }
            for call in &calls {
                if let Err(error) =
                    observer.emit(ModelEvent::Call(call.clone())).await?
                {
                    return Ok(Err(error));
                }
            }
            let finish = if calls.is_empty() {
                Finish::stop()
            } else {
                Finish::tool_use()
            };
            observer.emit(ModelEvent::Finish(finish)).await
        })
    }))
}
#[derive(Clone, Default)]
pub struct Trace {
    pub started: Rc<tokio::sync::Notify>,
    pub barrier: Option<Rc<tokio::sync::Barrier>>,
    pub prepared: Rc<RefCell<Vec<InvocationId>>>,
    pub active: Rc<Cell<usize>>,
    pub peak: Rc<Cell<usize>>,
    pub completed: Rc<Cell<usize>>,
}
impl Trace {
    pub fn binding(
        &self,
        ctx: &CallContext,
        serial: bool,
        delays: Vec<u64>,
        failures: Vec<bool>,
    ) -> ToolBinding {
        let trace = self.clone();
        let executor = ToolExecutor(Rc::new(move |ctx, (batch, call, _)| {
            let trace = trace.clone();
            let index = batch
                .calls
                .iter()
                .position(|item| item.id == call.id)
                .unwrap();
            let delay = delays[index];
            let fails = failures[index];
            trace.prepared.borrow_mut().push(call.id.clone());
            Box::pin(async move {
                let prepared = PreparedCall(Rc::new(move |_, _| {
                    let trace = trace.clone();
                    Box::pin(async move {
                        trace.active.set(trace.active.get() + 1);
                        trace.started.notify_one();
                        trace
                            .peak
                            .set(trace.peak.get().max(trace.active.get()));
                        if let Some(barrier) = &trace.barrier {
                            barrier.wait().await;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(
                            delay,
                        ))
                        .await;
                        trace.active.set(trace.active.get() - 1);
                        trace.completed.set(trace.completed.get() + 1);
                        let result = if fails {
                            Err(CallFailure::kernel(
                                FailureKind::Provider,
                                "generated_failure",
                                "属性生成的工具失败",
                            ))
                        } else {
                            Ok(ToolOutput {
                                value: Data::Unsigned(index as u64),
                                content: vec![],
                            })
                        };
                        Ok(result)
                    })
                }));
                Ok(Ok(ServiceRef::new(ctx.publish(Rc::new(prepared))?)?))
            })
        }));
        ToolBinding {
            definition: ToolDefinition {
                name: "property-tool".into(),
                description: String::new(),
                input_schema: Data::Null,
            },
            generation: "property-generation".into(),
            serial,
            executor: ServiceRef::new(ctx.publish(Rc::new(executor)).unwrap())
                .unwrap(),
        }
    }
}
pub fn calls(count: usize) -> Vec<Call> {
    (0..count)
        .map(|index| Call {
            id: InvocationId(format!("call-{index}")),
            tool: "property-tool".into(),
            arguments: Data::Unsigned(index as u64),
        })
        .collect()
}
