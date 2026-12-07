//! btw 的执行硬边界与绑定父会话的状态/反馈工具。
use crate::coordinator::Engine;
use crate::*;
use serde_json::json;

/// core协调器承载的可选支线能力；修改启动配置后生效。
#[derive(
    Clone, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(default, deny_unknown_fields)]
#[schemars(rename = "BtwSettings")]
pub struct Settings {
    /// 启用显式/btw入口；关闭时拒绝创建支线且没有后台模型请求。
    pub enabled: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// 只接收已核验的内置读取路径，扩展声明 Read 无法获得旁路能力。
fn special_read(spec: &ToolSpec) -> bool {
    spec.permission == Permission::Read
        && matches!(
            spec.name.as_str(),
            "history.read"
                | "history.search"
                | "tools.list"
                | "tools.capabilities"
        )
}

pub(crate) fn feedback_spec() -> ToolSpec {
    ToolSpec {
        name: "btw.parent".into(),
        description: "查询绑定主会话的当前状态与后续消息；可附带反馈正文。目标由宿主固定。".into(),
        input: json!({
            "type": "object", "properties": {
                "feedback": {"type": "string", "maxLength": 8192}
            }, "additionalProperties": false
        }),
        output: json!({"type": "object"}),
        generation: 0,
        permission: Permission::Read,
        parallel: false,
        default_policy: None,
    }
}

impl Engine {
    pub(crate) fn verified_btw_read(&self, spec: &ToolSpec) -> bool {
        self.tools.verified_read(spec)
            || (spec.generation == 0 && special_read(spec))
    }
    pub(crate) fn check_btw_tool(
        &self,
        run: Id,
        spec: &ToolSpec,
    ) -> Result<()> {
        self.check_btw_sources(run)?;
        let Some(domain) = self
            .snapshot
            .subagents
            .get(&run)
            .filter(|domain| domain.read_only)
        else {
            return Ok(());
        };
        if !self.verified_btw_read(spec) && *spec != feedback_spec() {
            return Err(Error::PermissionDenied(
                "btw 仅授予核验读取工具".into(),
            ));
        }
        if let Some(parent) = domain.parent_run {
            let parent = self.controls.get(&parent).ok_or(Error::Cancelled)?;
            if parent.cancel.is_cancelled() || parent.stop.is_cancelled() {
                return Err(Error::Cancelled);
            }
        }
        let child = self.controls.get(&run).ok_or(Error::Cancelled)?;
        if child.cancel.is_cancelled() || child.stop.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    pub(crate) fn btw_parent(
        &mut self,
        run: Id,
        call: &ToolCall,
    ) -> Result<crate::runner::Authorization> {
        self.check_btw_sources(run)?;
        let domain = self
            .snapshot
            .subagents
            .get(&run)
            .filter(|domain| domain.read_only)
            .ok_or_else(|| {
                Error::PermissionDenied("btw.parent 仅属于隔离旁路".into())
            })?;
        let parent = domain.parent_run.map(|id| self.run_of(id)).transpose()?;
        let owner_id = domain
            .owner_agent
            .or_else(|| parent.map(|run| run.agent))
            .ok_or(Error::Cancelled)?;
        let owner = self.snapshot.subject(owner_id).ok_or(Error::Cancelled)?;
        let (agent, session, child) = (
            owner.id,
            domain.owner_session.unwrap_or(owner.session),
            domain.agent.id,
        );
        let state = parent
            .map_or_else(|| "Idle".into(), |run| format!("{:?}", run.state));
        let messages = self.btw_recent_messages(session)?;
        if let Some(text) = call.arguments["feedback"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
        {
            let id = self.id();
            self.snapshot.mail.push(Mail {
                id,
                from: child,
                to: agent,
                task: None,
                reply_to: None,
                text: format!("btw Run {run} 反馈：{text}"),
            });
            self.publish(EventKind::Changed);
        }
        Ok(crate::runner::Authorization::Special(json!({
            "agent": agent, "session": session,
            "state": state, "recent_messages_newest_first": messages,
        })))
    }

    /// 任一授权修订均回收旁路，后续可按新权限重新创建。
    pub(crate) fn cancel_btw_on_policy_change(&self) {
        for domain in self
            .snapshot
            .subagents
            .values()
            .filter(|domain| domain.read_only && !domain.drained)
        {
            if let Some(control) = self.controls.get(&domain.run) {
                control.cancel.cancel();
            }
        }
    }
}
