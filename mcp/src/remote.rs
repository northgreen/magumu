//! 外置 MCP 的有限宿主能力；禁止创建宿主资源或复制权限权威。
use crate::bridge::{Bridge, protocol};
use composition_compat::portable::{CallContext, ServiceRef};
use magumu_agent::module_capabilities::{
    attachments::AttachmentsClient,
    cancellation::StopSignal,
    capabilities::{CandidateSession, CandidateSessionClient},
    tools::{
        Ticket, ToolCallback, ToolControlClient, ToolRegistrationClient, ToolSession,
        ToolSessionClient,
    },
};
use magumu_agent::{Error, Result, ToolOutput, ToolSpec};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};
use tokio_util::sync::CancellationToken;

/// 初始化取得的持久宿主 session；上下文由持续受管 pump 提供。
pub struct Host {
    context: RefCell<CallContext>,
    tools: ServiceRef<ToolSession>,
    candidates: ServiceRef<CandidateSession>,
    attachments: AttachmentsClient,
    registrations: RefCell<BTreeMap<String, BTreeMap<String, Ticket>>>,
    published: RefCell<BTreeSet<String>>,
}
impl Host {
    /// 只接收组件声明注入的能力，所有原始 Rc 均留在宿主。
    pub fn new(
        context: CallContext,
        tools: ServiceRef<ToolSession>,
        candidates: ServiceRef<CandidateSession>,
        attachments: AttachmentsClient,
    ) -> Self {
        Self {
            context: RefCell::new(context),
            tools,
            candidates,
            attachments,
            registrations: RefCell::new(BTreeMap::new()),
            published: RefCell::new(BTreeSet::new()),
        }
    }
    /// 仅由在途管理 pump 绑定；停止 pump 前先排空所有会话。
    pub fn bind(&self, context: CallContext) {
        *self.context.borrow_mut() = context;
    }
    fn context(&self) -> CallContext {
        self.context.borrow().clone()
    }
    pub(crate) fn published(&self, server: &str) -> bool {
        self.published.borrow().contains(server)
    }
    fn candidates(&self) -> Result<CandidateSessionClient> {
        CandidateSessionClient::new(self.candidates.object.clone(), self.context()).map_err(edge)
    }
    /// 显式批准目录，只注册回调，执行与审批仍由宿主 Tools 处理。
    pub async fn approve(&self, server: &str, bridge: &Bridge) -> Result<Vec<ToolSpec>> {
        let (slot, revision, candidates, audit) = {
            let servers = bridge.servers.borrow();
            let connected = servers
                .get(server)
                .ok_or_else(|| Error::Unknown("MCP服务器".into()))?;
            (
                connected.session.clone(),
                connected.revision.clone(),
                connected.candidates.clone(),
                connected.audit.clone(),
            )
        };
        let guard = slot.read().await;
        let session = guard.as_ref().ok_or(Error::Interrupted)?;
        if session.catalog_revision() != revision.get() {
            return Err(Error::InvalidTransition("MCP候选目录已失效".into()));
        }
        let client =
            ToolSessionClient::new(self.tools.object.clone(), self.context()).map_err(edge)?;
        for (remote, spec) in candidates {
            if self
                .registrations
                .borrow()
                .get(server)
                .is_some_and(|entries| entries.contains_key(&remote))
            {
                continue;
            }
            let slot = slot.clone();
            let revision = revision.clone();
            let store = self.attachments.clone();
            let identity = server.to_owned();
            let name = remote.clone();
            let audit = audit.clone();
            let callback = ToolCallback::new(Rc::new(move |context, input, control| {
                let slot = slot.clone();
                let revision = revision.clone();
                let store = store.clone();
                let identity = identity.clone();
                let name = name.clone();
                let audit = audit.clone();
                Box::pin(async move {
                    let cancel = CancellationToken::new();
                    let token = cancel.clone();
                    let signal = context
                        .publish(Rc::new(StopSignal::new(move || {
                            token.cancel();
                        })))
                        .map_err(edge)?;
                    let control =
                        ToolControlClient::new(control.object, context.clone()).map_err(edge)?;
                    control
                        .subscribe_cancel(ServiceRef::new(signal).map_err(edge)?)
                        .await
                        .map_err(edge)?;
                    let guard = slot.read().await;
                    let session = guard.as_ref().ok_or(Error::Interrupted)?;
                    if session.catalog_revision() != revision.get() {
                        return Err(Error::ToolUnavailable("MCP目录已失效".into()));
                    }
                    let arguments = input.arguments.into_json().map_err(edge)?;
                    let args = arguments
                        .as_object()
                        .cloned()
                        .ok_or_else(|| Error::InvalidArguments("MCP参数须为对象".into()))?;
                    let _audit = match audit {
                        Some(port) => {
                            let correlation = magumu_agent::network_audit::Correlation {
                                agent: Some(input.agent),
                                task: Some(input.task),
                                run: Some(input.run),
                                ..Default::default()
                            };
                            Some(tokio::select! {
                                _ = cancel.cancelled() => return Err(Error::Cancelled),
                                lease = port.correlate(name.clone(), correlation) => lease,
                            })
                        }
                        None => None,
                    };
                    let result = session
                        .call(
                            rmcp::model::CallToolRequestParams::new(name).with_arguments(args),
                            &cancel,
                        )
                        .await
                        .map_err(protocol)?;
                    convert(result, store.in_context(context), &identity).await
                })
            }));
            let callback =
                ServiceRef::new(self.context().publish(Rc::new(callback)).map_err(edge)?)
                    .map_err(edge)?;
            let ticket = client.register(spec, callback).await.map_err(edge)??;
            self.registrations
                .borrow_mut()
                .entry(server.into())
                .or_default()
                .insert(remote, ticket);
        }
        Ok(self
            .registrations
            .borrow()
            .get(server)
            .into_iter()
            .flat_map(|entries| entries.values().map(|ticket| ticket.spec.clone()))
            .collect())
    }
    pub(crate) async fn publish_group(&self, server: &str, bridge: &Bridge) -> Result<u64> {
        let members = bridge
            .servers
            .borrow()
            .get(server)
            .ok_or_else(|| Error::Unknown("MCP服务器".into()))?
            .candidates
            .values()
            .map(|spec| magumu_agent::capability::Member::Tool(spec.name.clone()))
            .collect();
        let revision = self
            .candidates()?
            .register(magumu_agent::capability::Definition {
                name: crate::bridge::group_name(server),
                description: format!("MCP服务器：{server}"),
                members,
            })
            .await
            .map_err(edge)??;
        self.published.borrow_mut().insert(server.into());
        Ok(revision)
    }
    pub(crate) async fn refresh(
        &self,
        server: &str,
        candidates: &BTreeMap<String, ToolSpec>,
    ) -> Result<()> {
        let removed = {
            let mut registrations = self.registrations.borrow_mut();
            let Some(entries) = registrations.get_mut(server) else {
                return Ok(());
            };
            let removed: Vec<_> = entries
                .iter()
                .filter_map(|(remote, ticket)| {
                    let mut expected = ticket.spec.clone();
                    expected.generation = 0;
                    (candidates.get(remote) != Some(&expected)).then(|| remote.clone())
                })
                .collect();
            removed
                .into_iter()
                .filter_map(|name| entries.remove(&name))
                .collect::<Vec<_>>()
        };
        for ticket in removed {
            self.revoke(ticket).await?;
        }
        Ok(())
    }
    async fn revoke(&self, ticket: Ticket) -> Result<()> {
        ToolRegistrationClient::new(ticket.lease.object, self.context())
            .map_err(edge)?
            .revoke()
            .await
            .map_err(edge)?
    }
    pub(crate) async fn close(&self, server: &str) -> Result<()> {
        if self.published.borrow_mut().remove(server) {
            self.candidates()?
                .revoke(crate::bridge::group_name(server))
                .await
                .map_err(edge)?;
        }
        let entries = self
            .registrations
            .borrow_mut()
            .remove(server)
            .unwrap_or_default();
        for (_, ticket) in entries {
            self.revoke(ticket).await?;
        }
        Ok(())
    }
}
/// 保留真实组件错误文本，宿主边界失败无法继续发送远端请求。
pub fn edge(error: composition_compat::Error) -> Error {
    Error::Protocol(error.to_string())
}

async fn convert(
    result: rmcp::model::CallToolResult,
    store: AttachmentsClient,
    server: &str,
) -> Result<ToolOutput> {
    use base64::Engine;
    if result.is_error == Some(true) {
        return Err(Error::InvalidOutput("MCP远端工具报告isError".into()));
    }
    let mut value = serde_json::to_value(result)
        .map_err(|_| Error::InvalidOutput("MCP工具结果编码失败".into()))?;
    let mut content = Vec::new();
    for item in value["content"].as_array_mut().into_iter().flatten() {
        if !matches!(
            item["type"].as_str(),
            Some("text" | "image" | "resource_link" | "resource")
        ) {
            return Err(Error::InvalidOutput("MCP工具载荷类型尚未支持".into()));
        }
        if item["type"] != "image" {
            continue;
        }
        let encoded = item["data"]
            .as_str()
            .ok_or_else(|| Error::InvalidOutput("MCP图片缺少数据".into()))?;
        if encoded.len() > 12 * 1024 * 1024 {
            return Err(Error::InvalidOutput("MCP图片超过配额".into()));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| Error::InvalidOutput("MCP图片编码无效".into()))?;
        let image = store
            .import(bytes, format!("MCP:{server}"))
            .await
            .map_err(edge)??;
        if item["mimeType"] != image.mime {
            return Err(Error::InvalidOutput("MCP图片MIME与内容矛盾".into()));
        }
        item.as_object_mut().unwrap().remove("data");
        item["image"] = serde_json::to_value(&image)
            .map_err(|_| Error::InvalidOutput("MCP图片引用编码失败".into()))?;
        content.push(magumu_agent::ContentBlock::Image { image });
    }
    Ok(ToolOutput { value, content })
}
