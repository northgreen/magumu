//! Run所有的远端更新与权限回调；权威始终来自实时Policy。
use crate::coordinator::ActorClient as Client;
use crate::module_capabilities::cancellation::StopSignal;
use crate::*;
use composition_compat::portable::{CallContext, CallEffect, ServiceRef};
use composition_compat::{Data, component_interface};
use tokio_util::sync::CancellationToken;

/// 仅授予当前执行提供者的调用级能力。
pub struct Observer {
    pub(crate) client: Client,
    pub(crate) run: Id,
    pub(crate) backend: String,
    pub(crate) bridge: Option<ToolSpec>,
    pub(crate) cancel: CancellationToken,
    pub(crate) finished: CancellationToken,
}

#[component_interface(
    namespace = "agent",
    name = "execution_observer",
    version = 2,
    portable
)]
impl Observer {
    /// 以独立受管回调推送取消，避免占住原执行请求的宿主恢复槽。
    pub fn subscribe_cancel(
        &self,
        context: CallContext,
        signal: ServiceRef<StopSignal>,
    ) -> composition_compat::Result<CallEffect<()>> {
        let cancel = self.cancel.clone();
        let finished = self.finished.clone();
        Ok(crate::module_capabilities::cancellation::subscribe(
            context,
            signal,
            Box::pin(async move {
                tokio::select! {
                    biased;
                    _ = finished.cancelled() => false,
                    _ = cancel.cancelled() => true,
                }
            }),
        ))
    }
    /// 转交远端文字增量，不伪造模型请求或供应商usage。
    pub async fn text(
        &self,
        text: String,
    ) -> composition_compat::Result<Result<()>> {
        Ok(self
            .send(crate::runner::WorkerEvent::Delta {
                run: self.run,
                text,
            })
            .await)
    }

    /// 保存带显式remote_reported标记的工具事实。
    pub async fn report(
        &self,
        report: super::execution::Report,
    ) -> composition_compat::Result<Result<()>> {
        Ok(self
            .send(crate::runner::WorkerEvent::RemoteReport {
                run: self.run,
                report,
            })
            .await)
    }

    /// 统一acp.bridge作用域；远端title/name都不会被解释成本地工具身份。
    pub async fn permission(
        &self,
        id: String,
        kind: String,
        input: Data,
    ) -> composition_compat::Result<Result<bool>> {
        Ok(self.authorize(id, kind, input).await)
    }

    /// 取消只唤醒协议层；执行提供者仍须排空所有回调和子进程。
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.cancel.cancelled().await;
        Ok(())
    }

    /// 连接结束后撤销待决回调，随后执行作用域仍需完整排空。
    pub fn finish(&self) -> composition_compat::Result<()> {
        self.finished.cancel();
        self.cancel.cancel();
        Ok(())
    }
}

impl Observer {
    async fn send(&self, event: crate::runner::WorkerEvent) -> Result<()> {
        self.client
            .tx
            .send(crate::coordinator::Input::Worker(event))
            .await
            .map_err(|_| Error::Interrupted)
    }

    async fn authorize(
        &self,
        id: String,
        kind: String,
        input: Data,
    ) -> Result<bool> {
        let Some(spec) = self.bridge.clone() else {
            return Ok(false);
        };
        let call = ToolCall {
            id: format!("acp-permission:{id}"),
            name: spec.name.clone(),
            arguments: serde_json::json!({
                "provider": self.backend,
                "kind": kind,
                "raw_input": input.into_json().map_err(|error|
                    Error::Protocol(error.to_string()))?,
            }),
        };
        let decision = super::policy::authorize(
            &self.client,
            self.run,
            spec.clone(),
            call.clone(),
            false,
        )
        .await?;
        let answer = match decision {
            super::policy::Decision::Allowed => return Ok(true),
            super::policy::Decision::Wait(answer) => {
                answer.wait(&self.cancel).await?
            }
            _ => return Ok(false),
        };
        if !matches!(answer, super::policy::Answer::Approval { allowed: true })
        {
            return Ok(false);
        }
        // 真实角色、task ceiling、字段规则和lease在人工回答后重新复核。
        Ok(matches!(
            super::policy::authorize(&self.client, self.run, spec, call, true)
                .await?,
            super::policy::Decision::Allowed
        ))
    }
}

/// 单一内部桥定义；执行准入冻结和实际回调必须使用同一ToolSpec。
pub(crate) fn bridge_spec() -> ToolSpec {
    ToolSpec {
        name: "acp.bridge".into(),
        description: "显式批准受信外部Agent报告的操作；非OS沙箱".into(),
        input: serde_json::json!({
            "type": "object",
            "properties": {
                "provider": {"type": "string"},
                "kind": {"type": "string"},
                "raw_input": {"type": "object", "additionalProperties": true},
            },
            "required": ["provider", "kind", "raw_input"],
            "additionalProperties": false,
        }),
        output: serde_json::json!({"type": "boolean"}),
        generation: 0,
        permission: Permission::Execute,
        parallel: false,
        default_policy: None,
    }
}
