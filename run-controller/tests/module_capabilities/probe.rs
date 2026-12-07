//! 两种部署共享同一注入声明与业务；模块没有 Tools/Application 私有句柄。
use composition_compat::{
    Component, component_interface,
    portable::{CallContext, CallEffect, ServiceRef},
};
use magumu_run_controller::module_capabilities::cancellation::StopSignal;
use magumu_run_controller::{
    ContentBlock, Permission, ToolOutput, ToolSpec,
    module_capabilities::{
        attachments::AttachmentsClient,
        audit::AuditClient,
        capabilities::{
            CandidateSession, CandidateSessionClient, CandidatesClient,
        },
        tools::{
            Ticket, ToolCallback, ToolControlClient, ToolRegistrationClient,
            ToolRegistryClient, ToolSession, ToolSessionClient,
        },
    },
    network_audit::{Correlation, Outcome, Progress, Purpose, Start},
};
use std::{cell::RefCell, rc::Rc};

/// 同源模块执行和真实动态注册的验收组件。
#[derive(Component)]
#[component(portable, initialize = initialize,
    input_name = "test.module_probe.inputs")]
pub struct Probe {
    #[inject]
    tools: ToolRegistryClient,
    #[inject]
    attachments: AttachmentsClient,
    #[inject]
    audit: AuditClient,
    #[inject]
    candidates: CandidatesClient,
    #[state]
    ticket: RefCell<Option<Ticket>>,
    #[state]
    session: RefCell<Option<ServiceRef<ToolSession>>>,
    #[state]
    candidates_session: RefCell<Option<ServiceRef<CandidateSession>>>,
}
async fn initialize(
    instance: Probe,
    context: CallContext,
) -> composition_compat::Result<CallEffect<Probe>> {
    let session = instance.tools.in_context(context.clone()).open().await?;
    let candidates = instance.candidates.in_context(context).open().await?;
    *instance.session.borrow_mut() = Some(session);
    *instance.candidates_session.borrow_mut() = Some(candidates);
    Ok(CallEffect::read(instance))
}
#[component_interface(
    namespace = "test",
    name = "module_probe",
    version = 1,
    portable
)]
impl Probe {
    /// 宿主只接收公开工具 DTO 和类型化回调，返回实际代次。
    pub async fn register(
        &self,
        context: CallContext,
        png: Vec<u8>,
        persistent: bool,
    ) -> composition_compat::Result<ToolSpec> {
        let attachments = self.attachments.clone();
        let audit = self.audit.clone();
        let callback =
            ToolCallback::new(Rc::new(move |context, input, control| {
                let attachments = attachments.in_context(context.clone());
                let audit = audit.in_context(context.clone());
                let png = png.clone();
                Box::pin(async move {
                    let (stop, mut stopped) =
                        tokio::sync::watch::channel(false);
                    let signal = StopSignal::new(move || {
                        stop.send_replace(true);
                    });
                    let signal =
                        context.publish(Rc::new(signal)).map_err(foreign)?;
                    let control =
                        ToolControlClient::new(control.object, context)
                            .map_err(foreign)?;
                    control
                        .subscribe_cancel(
                            ServiceRef::new(signal).map_err(foreign)?,
                        )
                        .await
                        .map_err(foreign)?;
                    control
                        .progress("module-progress".into())
                        .await
                        .map_err(foreign)?;
                    if control.is_cancelled().await.map_err(foreign)? {
                        return Err(magumu_run_controller::Error::Cancelled);
                    }
                    let arguments =
                        input.arguments.into_json().map_err(foreign)?;
                    if arguments
                        .get("wait_cancel")
                        .and_then(|value| value.as_bool())
                        == Some(true)
                    {
                        control
                            .progress("waiting-for-cancel".into())
                            .await
                            .map_err(foreign)?;
                        if !*stopped.borrow() {
                            stopped.changed().await.map_err(|_| {
                                magumu_run_controller::Error::Interrupted
                            })?;
                        }
                        return Err(magumu_run_controller::Error::Cancelled);
                    }
                    tokio::task::spawn_local(async {
                        tokio::time::sleep(std::time::Duration::from_millis(3))
                            .await;
                    })
                    .await
                    .map_err(|_| magumu_run_controller::Error::Interrupted)?;
                    let id = audit
                        .begin(Start {
                            purpose: Purpose::Mcp,
                            route: "http".into(),
                            correlation: Correlation {
                                agent: Some(input.agent),
                                task: Some(input.task),
                                run: Some(input.run),
                                ..Correlation::default()
                            },
                            sent_bytes: Some(7),
                        })
                        .await
                        .map_err(foreign)?
                        .map_err(|_| {
                            magumu_run_controller::Error::NetworkAuditBeforeSend
                        })?;
                    let image = attachments
                        .import(png.clone(), "module-image".into())
                        .await
                        .map_err(foreign)??;
                    // 同一宿主 owner 跨 ABI 返回 typed Bytes，引用不会变成路径。
                    let read: composition_compat::Bytes = attachments
                        .read(image.clone())
                        .await
                        .map_err(foreign)??;
                    assert_eq!(read.0, png);
                    audit
                        .finish(
                            id,
                            Outcome::Completed,
                            Progress {
                                send_invoked: true,
                                sent_bytes: Some(7),
                                status: Some(200),
                                received_bytes: Some(8),
                                chunks: Some(1),
                                phase: "response_body".into(),
                            },
                        )
                        .await
                        .map_err(foreign)?
                        .map_err(|_| {
                            magumu_run_controller::Error::NetworkAuditAfterSend
                        })?;
                    Ok(ToolOutput {
                        value: serde_json::json!({"ok": true}),
                        content: vec![ContentBlock::Image { image }],
                    })
                })
            }));
        let callback = ServiceRef::new(context.publish(Rc::new(callback))?)?;
        let spec = ToolSpec {
            name: "portable.probe".into(),
            description: "类型化模块工具".into(),
            input: serde_json::json!({"type":"object", "properties":{
                "wait_cancel":{"type":"boolean"}},
                "additionalProperties": false}),
            output: serde_json::json!({"type":"object", "properties":{
                "ok":{"type":"boolean"}}, "required":["ok"],
                "additionalProperties": false}),
            generation: 0,
            permission: Permission::Read,
            parallel: true,
            default_policy: None,
        };
        let ticket = if persistent {
            let session = self.session.borrow().as_ref().unwrap().clone();
            ToolSessionClient::new(session.object, context.clone())?
                .register(spec, callback)
                .await?
        } else {
            self.tools
                .in_context(context.clone())
                .register(spec, callback)
                .await?
        }
        .map_err(component)?;
        let spec = ticket.spec.clone();
        let group = self.candidates_session.borrow().as_ref().unwrap().clone();
        CandidateSessionClient::new(group.object, context)?
            .register(magumu_run_controller::capability::Definition {
                name: "mcp.probe".into(),
                description: "模块候选组".into(),
                members: vec![magumu_run_controller::capability::Member::Tool(
                    spec.name.clone(),
                )],
            })
            .await?
            .map_err(component)?;
        *self.ticket.borrow_mut() = Some(ticket);
        Ok(spec)
    }
    /// 使用 ticket 的限代次撤销能力，随后旧快照应失效。
    pub async fn revoke(
        &self,
        context: CallContext,
    ) -> composition_compat::Result<()> {
        let ticket = self.ticket.borrow_mut().take();
        if let Some(ticket) = ticket {
            ToolRegistrationClient::new(ticket.lease.object, context.clone())?
                .revoke()
                .await?
                .map_err(component)?;
        }
        let group = self.candidates_session.borrow().as_ref().unwrap().clone();
        CandidateSessionClient::new(group.object, context)?
            .revoke("mcp.probe".into())
            .await?;
        Ok(())
    }
}
fn foreign(error: impl std::fmt::Display) -> magumu_run_controller::Error {
    magumu_run_controller::Error::Protocol(error.to_string())
}
fn component(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
