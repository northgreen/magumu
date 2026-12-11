//! 唯一旧模型客户端桥；后续领域Model替换集中在此处。
use super::*;
use crate::{ModelEvent, ModelFinish, StopReason};
use magumu_agent::model::{ModelEvent as Event, Request};
use tokio::sync::mpsc;
use tracing::Instrument;

#[derive(Default)]
struct Stream {
    bytes: usize,
    nonempty: bool,
    calls: usize,
    finished: bool,
    finish: Option<ModelFinish>,
}
impl Adapter {
    pub(super) fn model(
        self: &Rc<Self>,
        ctx: &CallContext,
        prepared: Rc<Prepared>,
        expected: Request,
    ) -> composition_compat::Result<ServiceRef<k::Model>> {
        let state = self.clone();
        let expected = Rc::new(expected);
        let model =
            k::Model(Rc::new(move |ctx, (request, observer, control)| {
                let state = state.clone();
                let prepared = prepared.clone();
                let expected = expected.clone();
                Box::pin(async move {
                    state.model_error.replace(None);
                    state.model_finish.replace(None);
                    let result = if request != *expected {
                        Err(Error::Protocol(
                            "冻结模型请求与受管调用失配".into(),
                        ))
                    } else {
                        state.generate(&ctx, &prepared, observer, control).await
                    };
                    state.model_error.replace(result.as_ref().err().cloned());
                    Ok(result
                        .map_err(|error| state.failures.encode(error, None)))
                })
            }));
        ServiceRef::new(
            ctx.publish_prepared(Rc::new(model), &self.contracts.model)?,
        )
    }
    async fn generate(
        &self,
        ctx: &CallContext,
        prepared: &Prepared,
        observer: ServiceRef<k::Observer>,
        control: k::Control,
    ) -> Result<()> {
        let observer = k::ObserverClient::new(observer.object, ctx.clone())
            .map_err(convert::bridge)?;
        let cancel = self.worker.cancel.child_token();
        self.worker
            .request_control(|reply| crate::request_control::Operation::Begin {
                lease: self.worker.lease,
                index: prepared.request_index,
                cancel: cancel.clone(),
                reply,
            })
            .await?;
        let subscription = match control.subscribe(ctx).await {
            Ok(subscription) => subscription,
            Err(error) => {
                // 生成尚未开始也须交还Actor登记，保留最初的订阅错误。
                let _ = self
                    .worker
                    .request_control(|reply| {
                        crate::request_control::Operation::End {
                            lease: self.worker.lease,
                            index: prepared.request_index,
                            reply,
                        }
                    })
                    .await;
                return Err(convert::bridge(error));
            }
        };
        let waiting = subscription.wait();
        tokio::pin!(waiting);
        let mut request = prepared.request.clone();
        request.tools = magumu_tools_provider::object::project(&request.tools);
        request.audit = Some(self.worker.audit(&prepared.session));
        let (tx, mut rx) = mpsc::channel(32);
        // 此入口继续经过已有core客户端，保留预算、审计和重试准入。
        let client = crate::components::model::client(
            self.worker.client.application(),
            &prepared.model_name,
        );
        let task = tokio::task::spawn_local(
            client
                .generate(request, tx, cancel.clone())
                .in_current_span(),
        );
        let mut stream = Stream::default();
        let mut failure = None;
        let mut control_done = false;
        let mut batch =
            crate::components::model::batching::TextBatch::default();
        loop {
            let event = tokio::select! {
                biased;
                result = &mut waiting, if !control_done => {
                    control_done = true;
                    match result {
                        Ok(true) => { cancel.cancel(); }
                        Ok(false) => {}
                        Err(error) => {
                            retain_generation_failure(
                                &mut failure,
                                convert::bridge(error),
                            );
                            cancel.cancel();
                        }
                    }
                    continue;
                }
                event = batch.recv(&mut rx) => event,
            };
            let Some(event) = event else { break };
            if let Err(error) = self
                .forward(&observer, &mut stream, prepared.request_index, event)
                .await
            {
                retain_generation_failure(&mut failure, error);
                cancel.cancel();
            }
        }
        batch.report();
        let generated = task
            .await
            .map_err(|error| Error::Model(error.to_string()))
            .and_then(|result| result);
        if let Err(error) = generated {
            let error = if matches!(error, Error::RequestInterrupted) {
                // 请求中断权威由Actor登记签发，提供者的错误值不能伪造此信号。
                Error::Protocol("模型返回了宿主保留的请求中断分类".into())
            } else {
                error
            };
            retain_generation_failure(&mut failure, error);
        }
        // 已接受的Control等待也由其拥有者release并排空。
        let released = subscription.release().await.map_err(convert::bridge);
        if !control_done && let Err(error) = waiting.await {
            retain_generation_failure(&mut failure, convert::bridge(error));
        }
        if let Err(error) = released {
            retain_generation_failure(&mut failure, error);
        }
        // 结束登记在模型任务和所有已接收事件真实排空之后，旧身份不能清新槽。
        let ended = self
            .worker
            .request_control(|reply| crate::request_control::Operation::End {
                lease: self.worker.lease,
                index: prepared.request_index,
                reply,
            })
            .await;
        let interrupted = match ended {
            Ok(interrupted) => interrupted,
            Err(error) => {
                retain_generation_failure(&mut failure, error);
                false
            }
        };
        if interrupted
            && !self.worker.cancel.is_cancelled()
            && !self.worker.stop.is_cancelled()
            && (failure.is_none() || matches!(failure, Some(Error::Cancelled)))
        {
            failure = Some(Error::RequestInterrupted);
        }
        if failure.is_none() && !stream.finished {
            failure = Some(Error::Protocol(
                "model returned without terminal event".into(),
            ));
        }
        if failure.is_none() && !stream.nonempty && stream.calls == 0 {
            failure = Some(Error::Protocol(
                "模型未返回文本或工具调用；请检查模型及接口格式".into(),
            ));
        }
        let mut finish = stream.finish.unwrap_or(ModelFinish {
            reason: if stream.calls == 0 {
                StopReason::Stop
            } else {
                StopReason::ToolUse
            },
            raw_reason: None,
        });
        if let Some(error) = &failure {
            finish.reason = if matches!(error, Error::Cancelled) {
                StopReason::Aborted
            } else if finish.error().is_none() {
                StopReason::Error
            } else {
                finish.reason
            };
        }
        let domain_error = finish.error();
        self.model_finish.replace(Some(finish.clone()));
        let mut neutral_finish = convert::finish(&finish);
        // 历史保存供应商原值，中立终态显式表达本次交付内容。
        if domain_error.is_none()
            || matches!(failure, Some(Error::RequestInterrupted))
        {
            neutral_finish.reason = if stream.calls == 0 {
                k::model::StopReason::Stop
            } else {
                k::model::StopReason::ToolUse
            };
        }
        emit_finish_preserving_failure(
            &observer,
            neutral_finish,
            &self.failures,
            failure.or(domain_error),
        )
        .await
    }
    async fn forward(
        &self,
        observer: &k::ObserverClient,
        stream: &mut Stream,
        index: usize,
        event: ModelEvent,
    ) -> Result<()> {
        let event = match event {
            ModelEvent::Finished => {
                stream.finished = true;
                return Ok(());
            }
            ModelEvent::End(mut finish) => {
                finish.raw_reason = finish
                    .raw_reason
                    .map(|reason| reason.chars().take(128).collect());
                if stream.finish.replace(finish).is_some() {
                    return Err(Error::Protocol(
                        "duplicate model end metadata".into(),
                    ));
                }
                stream.finished = true;
                return Ok(());
            }
            ModelEvent::Text(text) => {
                stream.nonempty |= !text.trim().is_empty();
                stream.bytes = stream.bytes.saturating_add(text.len());
                if stream.bytes > 2_097_152 {
                    return Err(Error::Protocol(
                        "model text exceeds 2MiB per generation".into(),
                    ));
                }
                Event::Delta(text)
            }
            ModelEvent::Call(call) => {
                stream.calls += 1;
                Event::Call(convert::call(&call)?)
            }
            ModelEvent::Replay(replay) => {
                replay.validate(&replay.domain)?;
                Event::Replay(convert::replay(&replay)?)
            }
            ModelEvent::Usage { input, output } => {
                self.worker
                    .send(WorkerEvent::Usage {
                        run: self.worker.run,
                        request: crate::request_control::Identity {
                            lease: self.worker.lease,
                            index,
                        },
                        input,
                        output,
                    })
                    .await?;
                Event::Usage(k::model::Usage {
                    input,
                    output,
                    ..Default::default()
                })
            }
            ModelEvent::UsageDetails(usage) => {
                usage.validate()?;
                self.worker
                    .send(WorkerEvent::UsageDetails {
                        run: self.worker.run,
                        request: crate::request_control::Identity {
                            lease: self.worker.lease,
                            index,
                        },
                        usage: usage.clone(),
                    })
                    .await?;
                Event::Usage(convert::usage(&usage))
            }
        };
        observer
            .emit(event)
            .await
            .map_err(convert::bridge)?
            .map_err(|error| self.failures.decode(&error))
    }
}

// 与模型服务一致：发送后审计失败优先，其余错误保留首次失败。
fn retain_generation_failure(failure: &mut Option<Error>, error: Error) {
    if failure.is_none() || matches!(error, Error::NetworkAuditAfterSend) {
        *failure = Some(error);
    }
}

async fn emit_finish_preserving_failure(
    observer: &k::ObserverClient,
    finish: k::model::Finish,
    failures: &failure::Failures,
    mut failure: Option<Error>,
) -> Result<()> {
    let emitted = observer
        .emit(Event::Finish(finish))
        .await
        .map_err(convert::bridge)
        .and_then(|result| result.map_err(|error| failures.decode(&error)));
    if let Err(error) = emitted {
        retain_generation_failure(&mut failure, error);
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[cfg(test)]
#[path = "model_bridge_tests.rs"]
mod tests;
