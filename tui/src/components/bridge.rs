//! UI的agent桥接组件；订阅泵归组件所有，关闭UI不会调用全局agent.shutdown
use super::desktop::DesktopSession;
use composition_compat::{Contract, Effect, InterfaceId, Method, Object, Shape, Value as Wire};
use next_agent::{Client, Command, Error, Event, Result, Snapshot};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
const INTERFACE: &str = "ui.agent_bridge/v1";
fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "ui".into(),
            name: "agent_bridge".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "command".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::String,
                },
            ),
            (
                "snapshot".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            ),
        ]),
    }
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("agent界面桥接调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
#[derive(Clone)]
pub struct AgentBridge {
    scope: composition_host::Scope,
    object: Object,
    events: broadcast::Sender<Event>,
    service: composition_host::Service,
}
impl AgentBridge {
    pub async fn mount(desktop: &DesktopSession, _: &Client) -> Result<Self> {
        let application = desktop.application();
        let (events, _) = broadcast::channel(256);
        let source = events.clone();
        let host = application.clone();
        let service = application
            .provide_in(
                &desktop.root_context(),
                contract(),
                vec![next_agent::components::coordinator::INTERFACE.into()],
                move |owner, executor| {
                    let application = host.clone();
                    let events = source.clone();
                    Box::pin(async move {
                        let backend = owner
                            .require_object(next_agent::components::coordinator::INTERFACE)
                            .await?;
                        let subscription = application
                            .scope_in(
                                &owner,
                                "ui.agent.subscription",
                                vec![next_agent::components::coordinator::INTERFACE.into()],
                            )
                            .await?;
                        let Wire::Object(stream) = backend
                            .invoke(&subscription.context(), "subscribe", vec![])
                            .await?
                        else {
                            return Err(foreign("agent订阅没有返回流"));
                        };
                        let stop = CancellationToken::new();
                        let token = stop.clone();
                        let event_stream = stream.clone();
                        let context = subscription.context();
                        let task = tokio::task::spawn_local(async move {
                            loop {
                                let result = event_stream.invoke(&context, "next", vec![]).await;
                                if token.is_cancelled() {
                                    break;
                                }
                                match result {
                                    Ok(Wire::String(input)) => {
                                        match serde_json::from_str::<Result<Event>>(&input) {
                                            Ok(Ok(event)) => {
                                                let _ = events.send(event);
                                            }
                                            _ => {
                                                let _ = events.send(Event {
                                                    sequence: u64::MAX,
                                                    kind: next_agent::EventKind::Changed,
                                                });
                                                tokio::task::yield_now().await;
                                            }
                                        }
                                    }
                                    _ => {
                                        let _ = events.send(Event {
                                            sequence: u64::MAX,
                                            kind: next_agent::EventKind::Closed,
                                        });
                                        break;
                                    }
                                }
                            }
                        });
                        let life = Rc::new(RefCell::new(Some((subscription, stream, task, stop))));
                        let cleanup = executor.endpoint(move |_, _| {
                            let life = life.clone();
                            Box::pin(async move {
                                Ok(Effect::new(
                                    Wire::Null,
                                    Box::new(move |context| {
                                        Box::pin(async move {
                                            let life = life.borrow_mut().take();
                                            if let Some((scope, stream, task, stop)) = life {
                                                stop.cancel();
                                                let close =
                                                    stream.invoke(&context, "close", vec![]).await;
                                                let join = task.await.map_err(foreign);
                                                let cleanup = scope.close().await;
                                                close?;
                                                join?;
                                                cleanup?;
                                            }
                                            Ok(())
                                        })
                                    }),
                                ))
                            })
                        })?;
                        owner.invoke(cleanup, Wire::Null).await?;
                        Object::export(
                            &executor,
                            owner,
                            contract(),
                            move |context, method, args| {
                                let backend = backend.clone();
                                Box::pin(async move {
                                    Ok(Effect::read(backend.invoke(&context, &method, args).await?))
                                })
                            },
                        )
                    })
                },
            )
            .await
            .map_err(bridge)?;
        let scope = application
            .scope_in(
                &desktop.root_context(),
                "ui.agent.client",
                vec![INTERFACE.into()],
            )
            .await
            .map_err(bridge)?;
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        Ok(Self {
            scope,
            object,
            events,
            service,
        })
    }
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
    pub async fn snapshot(&self) -> Result<Snapshot> {
        let Wire::String(output) = self
            .scope
            .call(&self.object, "snapshot", vec![])
            .await
            .map_err(bridge)?
        else {
            return Err(Error::Protocol("agent快照返回错误类型".into()));
        };
        tokio::task::spawn_blocking(move || serde_json::from_str::<Result<Snapshot>>(&output))
            .await
            .map_err(|error| Error::Protocol(format!("快照解码任务失败：{error}")))?
            .map_err(Error::from)?
    }
    pub async fn command(&self, command: Command) -> Result<next_agent::Id> {
        let Wire::String(output) = self
            .scope
            .call(
                &self.object,
                "command",
                vec![Wire::String(serde_json::to_string(&command)?)],
            )
            .await
            .map_err(bridge)?
        else {
            return Err(Error::Protocol("agent命令返回错误类型".into()));
        };
        serde_json::from_str::<Result<next_agent::Id>>(&output).map_err(Error::from)?
    }
    pub async fn close(self) -> Result<()> {
        self.scope.close().await.map_err(bridge)?;
        self.service.retire().await.map_err(bridge)
    }
}
