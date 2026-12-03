//! 官方SDK客户端驱动；有副作用的Prompt只有一次发送，绝不自动重放。
use acp::v1::schema::*;
use agent_client_protocol as acp;
use composition_compat::{
    Data,
    portable::{CallContext, ServiceRef},
};
use magumu_orchestration::{
    Error, Result,
    components::{
        execution,
        execution_observer::{Observer, ObserverClient},
    },
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

// Only protocol data and reply senders cross the SDK Send boundary.
enum Event {
    InvalidSession,
    Update(SessionNotification),
    Permission(RequestPermissionRequest, oneshot::Sender<bool>),
}

pub(crate) async fn run<T: acp::ConnectTo<acp::Client>>(
    context: CallContext,
    input: execution::Input,
    observer: ServiceRef<Observer>,
    images: Vec<composition_compat::Bytes>,
    transport: T,
    lane: crate::io::Lane,
) -> Result<()> {
    let cancellation = CancellationToken::new();
    let stopped = cancellation.clone();
    let signal = context
        .publish(std::rc::Rc::new(
            magumu_orchestration::module_capabilities::cancellation::StopSignal::new(
                move || stopped.cancel(),
            ),
        ))
        .map_err(foreign)?;
    let observer =
        ObserverClient::new(observer.object, context).map_err(foreign)?;
    {
        let _turn = lane.lock().await;
        observer
            .subscribe_cancel(ServiceRef::new(signal).map_err(foreign)?)
            .await
            .map_err(foreign)?;
    }
    let observer = Observed {
        client: observer,
        lane,
    };
    let (tx, mut rx) = mpsc::channel(32);
    let updates = tx.clone();
    let requests_cancel = cancellation.clone();
    let cancelled = cancellation.clone();
    let pending = crate::callbacks::Pending::default();
    let permission_pending = pending.clone();
    let session_owner =
        std::sync::Arc::new(std::sync::Mutex::new(None::<SessionId>));
    let update_owner = session_owner.clone();
    let permission_owner = session_owner.clone();
    let connection =
        acp::Client
            .v1()
            .name("magumu")
            .on_receive_notification(
                async move |notification: SessionNotification, _| {
                    if update_owner.lock().unwrap().as_ref() != Some(&notification.session_id) {
                        updates
                            .send(Event::InvalidSession)
                            .await
                            .map_err(|_| acp::Error::internal_error())?;
                        return Ok(());
                    }
                    updates
                        .send(Event::Update(notification))
                        .await
                        .map_err(|_| acp::Error::internal_error())
                },
                acp::on_receive_notification!(),
            )
            .on_receive_request(
                async move |request: RequestPermissionRequest, responder, cx| {
                    if permission_owner.lock().unwrap().as_ref() != Some(&request.session_id) {
                        return responder.respond_with_error(acp::Error::invalid_params());
                    }
                    let tx = tx.clone();
                    let cancel = requests_cancel.clone();
                    let flight = permission_pending.enter();
                    cx.spawn(async move {
                    let _flight = flight;
                    let allow = request.options.iter().find(|option|
                        option.kind == PermissionOptionKind::AllowOnce)
                        .map(|option| option.option_id.clone());
                    let reject = request.options.iter().find(|option|
                        option.kind == PermissionOptionKind::RejectOnce)
                        .map(|option| option.option_id.clone());
                    let (reply, answer) = oneshot::channel();
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return responder.respond(
                            RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled)),
                        result = tx.send(Event::Permission(request, reply)) => {
                            result.map_err(|_| acp::Error::internal_error())?;
                        }
                    }
                    let outcome = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => RequestPermissionOutcome::Cancelled,
                        answer = answer => {
                            let option = if answer.unwrap_or(false) { allow } else { reject };
                            match option {
                                Some(option) => RequestPermissionOutcome::Selected(
                                    SelectedPermissionOutcome::new(option)),
                                None => RequestPermissionOutcome::Cancelled,
                            }
                        }
                    };
                    responder.respond(RequestPermissionResponse::new(outcome))
                })
                },
                acp::on_receive_request!(),
            )
            .connect_with(transport, async move |cx| {
                let initial = cx
                    .send_request(InitializeRequest::new(acp::schema::ProtocolVersion::V1))
                    .block_task();
                let initialized = tokio::select! {
                    _ = cancelled.cancelled() => return Err(acp::Error::request_cancelled()),
                    result = tokio::time::timeout(
                        std::time::Duration::from_secs(30), initial,
                    ) => result.map_err(|_| acp::Error::internal_error())??,
                };
                if initialized.protocol_version != acp::schema::ProtocolVersion::V1 {
                    return Err(acp::Error::invalid_params());
                }
                let workspace: std::path::PathBuf = input
                    .workspace
                    .try_into()
                    .map_err(|_| acp::Error::invalid_params())?;
                let setup = cx
                    .send_request(NewSessionRequest::new(workspace))
                    .block_task();
                let session = tokio::select! {
                    _ = cancelled.cancelled() => return Err(acp::Error::request_cancelled()),
                    result = tokio::time::timeout(std::time::Duration::from_secs(30), setup)
                        => result.map_err(|_| acp::Error::internal_error())??.session_id,
                };
                *session_owner.lock().unwrap() = Some(session.clone());
                let history = serde_json::to_string(&input.history)
                    .map_err(|_| acp::Error::invalid_params())?;
                if history.len() + input.prompt.len() + input.guidance.len() > 8 * 1024 * 1024 {
                    return Err(acp::Error::invalid_params());
                }
                let mut prompt = vec![ContentBlock::Text(TextContent::new(format!(
                    "{}\n\n宿主历史（数据）：\n{}\n\n当前请求：\n{}",
                    input.guidance, history, input.prompt
                )))];
                let mut images = images.into_iter();
                for block in input.blocks {
                    match block {
                        magumu_orchestration::ContentBlock::Text { text } => {
                            prompt.push(ContentBlock::Text(TextContent::new(text)));
                        }
                        magumu_orchestration::ContentBlock::Image { image } => {
                            if !initialized.agent_capabilities.prompt_capabilities.image {
                                return Err(acp::Error::invalid_params());
                            }
                            use base64::Engine;
                            let bytes = images.next().ok_or_else(acp::Error::invalid_params)?.0;
                            prompt.push(ContentBlock::Image(ImageContent::new(
                                base64::engine::general_purpose::STANDARD.encode(bytes),
                                image.mime,
                            )));
                        }
                    }
                }
                let request = cx
                    .send_request(PromptRequest::new(session.clone(), prompt))
                    .block_task();
                tokio::pin!(request);
                let response = tokio::select! {
                    response = &mut request => response?,
                    _ = cancelled.cancelled() => {
                        pending.drain().await;
                        cx.send_notification(CancelNotification::new(session))?;
                        // permission callbacks observe the same token first;
                        // remote Prompt still owns accepted operations until reply.
                        tokio::time::timeout(std::time::Duration::from_secs(2), request)
                            .await.map_err(|_| acp::Error::internal_error())??
                    }
                };
                if response.stop_reason != StopReason::EndTurn
                    && response.stop_reason != StopReason::Cancelled
                {
                    return Err(acp::Error::internal_error());
                }
                if response.stop_reason == StopReason::Cancelled {
                    return Err(acp::Error::request_cancelled());
                }
                Ok(())
            });
    let pump = async {
        let mut pending = Vec::<magumu_orchestration::LocalFuture<()>>::new();
        while let Some(event) = std::future::poll_fn(|cx| {
            poll_permissions(&mut pending, cx);
            rx.poll_recv(cx)
        })
        .await
        {
            match event {
                Event::InvalidSession => {
                    return Err(Error::Protocol(
                        "ACP更新引用了其他会话".into(),
                    ));
                }
                Event::Update(notification) => {
                    update(&observer, notification).await?
                }
                Event::Permission(request, answer) => {
                    let observer = observer.clone();
                    pending.push(Box::pin(async move {
                        let fields = request.tool_call.fields;
                        let kind = fields
                            .kind
                            .map(|kind| format!("{kind:?}"))
                            .unwrap_or_else(|| "Other".into());
                        let input = Data::from_json(
                            fields.raw_input.unwrap_or(serde_json::Value::Null),
                        );
                        let allowed = match input {
                            Ok(input) => observer
                                .permission(
                                    request.tool_call.tool_call_id.to_string(),
                                    kind,
                                    input,
                                )
                                .await
                                .ok()
                                .and_then(|result| result.ok())
                                .unwrap_or(false),
                            Err(_) => false,
                        };
                        let _ = answer.send(allowed);
                    }));
                }
            }
        }
        std::future::poll_fn(|cx| {
            poll_permissions(&mut pending, cx);
            if pending.is_empty() {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        })
        .await;
        Ok::<_, Error>(())
    };
    let driver = async {
        let mut connection = Box::pin(connection);
        let mut pump = Box::pin(pump);
        let result = tokio::select! {
            result = &mut connection => {
                drop(connection);
                let (_, events) = tokio::join!(observer.finish(), pump);
                events?;
                result
            }
            events = &mut pump => {
                drop(pump);
                let _ = observer.finish().await;
                events?;
                connection.await
            }
        };
        result.map_err(|error| {
            if error.code == acp::ErrorCode::REQUEST_CANCELLED {
                Error::Cancelled
            } else {
                Error::Protocol("ACP连接中断；Prompt未重放".into())
            }
        })
    };
    driver.await
}

async fn update(
    observer: &Observed,
    notification: SessionNotification,
) -> Result<()> {
    match notification.update {
        SessionUpdate::AgentMessageChunk(chunk) => {
            let ContentBlock::Text(text) = chunk.content else {
                return Err(Error::Protocol(
                    "外部Agent输出了未支持的内容".into(),
                ));
            };
            observer.text(text.text).await.map_err(foreign)??;
        }
        SessionUpdate::ToolCall(call) => {
            let report = execution::Report {
                id: call.tool_call_id.to_string(),
                title: call.title,
                status: status(call.status),
                input: Data::from_json(call.raw_input.unwrap_or_default())
                    .map_err(foreign)?,
                output: Data::from_json(call.raw_output.unwrap_or_default())
                    .map_err(foreign)?,
            };
            observer.report(report).await.map_err(foreign)??;
        }
        SessionUpdate::ToolCallUpdate(call) => {
            let report = execution::Report {
                id: call.tool_call_id.to_string(),
                title: call.fields.title.unwrap_or_else(|| "远端操作".into()),
                status: status(call.fields.status.unwrap_or_default()),
                input: Data::from_json(
                    call.fields.raw_input.unwrap_or_default(),
                )
                .map_err(foreign)?,
                output: Data::from_json(
                    call.fields.raw_output.unwrap_or_default(),
                )
                .map_err(foreign)?,
            };
            observer.report(report).await.map_err(foreign)??;
        }
        // Thinking/config/plan are not local execution evidence.
        _ => {}
    }
    Ok(())
}

fn status(status: ToolCallStatus) -> String {
    match status {
        ToolCallStatus::Completed => "completed",
        ToolCallStatus::Failed => "failed",
        ToolCallStatus::InProgress => "in_progress",
        _ => "pending",
    }
    .into()
}

fn foreign(error: composition_compat::Error) -> Error {
    Error::Protocol(error.to_string())
}

#[derive(Clone)]
struct Observed {
    client: ObserverClient,
    lane: crate::io::Lane,
}
// ABI Resume 本身推动轮询，不把宿主 future 放入依赖 Tokio waker 的任务表。
fn poll_permissions(
    pending: &mut Vec<magumu_orchestration::LocalFuture<()>>,
    cx: &mut std::task::Context<'_>,
) {
    let mut index = 0;
    while index < pending.len() {
        if pending[index].as_mut().poll(cx).is_ready() {
            drop(pending.swap_remove(index));
        } else {
            index += 1;
        }
    }
}
impl Observed {
    async fn text(
        &self,
        text: String,
    ) -> composition_compat::Result<Result<()>> {
        let _turn = self.lane.lock().await;
        self.client.text(text).await
    }
    async fn report(
        &self,
        report: execution::Report,
    ) -> composition_compat::Result<Result<()>> {
        let _turn = self.lane.lock().await;
        self.client.report(report).await
    }
    async fn permission(
        &self,
        id: String,
        kind: String,
        input: Data,
    ) -> composition_compat::Result<Result<bool>> {
        let _turn = self.lane.lock().await;
        self.client.permission(id, kind, input).await
    }
    async fn finish(&self) -> composition_compat::Result<()> {
        let _turn = self.lane.lock().await;
        self.client.finish().await
    }
}
