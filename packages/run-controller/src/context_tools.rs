//! 可信用户的ctx入口；与模型工具共用Actor、Schema和知识权威。
//! 本 API 只对可信用户开放；任务/Run 创建与角色权限仍由原入口控制。
use crate::runner::Authorization;
use crate::*;
use serde_json::Value;

impl crate::coordinator::ActorClient {
    /// 执行可信用户的ctx操作，供slash服务复用模型工具的同一权威。
    /// arguments是工具JSON边缘，使用相同Schema；不能指定principal。
    /// 需要当前或最新已执行任务，仍检查角色白名单/写权限。无隐式任务、
    /// 摘要或模型生成；显式搜索可使用已授权配置的语义检索。
    /// 成功的投影修改等待Journal确认。取消等待不保证写入未发生，不可重试。
    pub async fn context_tool(
        &self,
        agent: Id,
        tool: ContextTool,
        arguments: Value,
    ) -> Result<Value> {
        self.wait_ready().await?;
        crate::capability::service::snapshot(&self.application()).await?;
        let (confirmed, ready) = tokio::sync::oneshot::channel();
        self.tx
            .send(crate::coordinator::Input::ConfirmSources(confirmed))
            .await
            .map_err(|_| Error::Interrupted)?;
        ready.await.map_err(|_| Error::Interrupted)??;
        let (reply, receiver) = tokio::sync::oneshot::channel();
        self.tx
            .send(crate::coordinator::Input::ContextTool {
                agent,
                tool,
                arguments,
                reply,
            })
            .await
            .map_err(|_| Error::Interrupted)?;
        match receiver.await.map_err(|_| Error::Interrupted)?? {
            Authorization::Special(value) => Ok(value),
            Authorization::Pending(receiver) => {
                let answer =
                    receiver.await.map_err(|_| Error::Interrupted)??;
                match answer {
                    crate::components::policy::Answer::Knowledge { page } => {
                        Ok(serde_json::to_value(page)?)
                    }
                    _ => Err(Error::Protocol("ctx返回了非知识异步结果".into())),
                }
            }
            _ => Err(Error::Protocol("ctx返回了非工具结果".into())),
        }
    }
}

impl crate::coordinator::Engine {
    /// 可信客户端也不得绕过角色、知识主体、Schema和当前任务归属。
    pub(crate) async fn user_context_tool(
        &mut self,
        id: Id,
        tool: ContextTool,
        arguments: Value,
    ) -> Result<Authorization> {
        let (agent, task, run) =
            self.user_context_authority(id, &tool, &arguments)?;
        if let Some(session) =
            self.cold_context_selector(tool.name(), &arguments)
        {
            let retained = self
                .load_authorized_context_selector(
                    &agent,
                    &task,
                    tool.name(),
                    &arguments,
                    session,
                )
                .await;
            let (agent, task, _) =
                self.user_context_authority(id, &tool, &arguments)?;
            return self.apply_prepared_context_selector(
                &agent,
                &task,
                tool.name(),
                &arguments,
                retained,
            );
        }
        match tool {
            ContextTool::Memory | ContextTool::Note => {
                self.knowledge_tool(&agent, &task, tool.name(), arguments)
            }
            _ => self.context_tool(run, &agent, &task, tool.name(), arguments),
        }
    }

    fn user_context_authority(
        &mut self,
        id: Id,
        tool: &ContextTool,
        arguments: &Value,
    ) -> Result<(Agent, Execution, Id)> {
        self.ensure_agent_available(id)?;
        if self.stopping
            || self.client.application().cancellation().is_cancelled()
        {
            return Err(Error::Interrupted);
        }
        if let Some(error) = &self.storage_error {
            return Err(error.clone());
        }
        let agent = self
            .snapshot
            .agents
            .get(&id)
            .ok_or_else(|| Error::Unknown("context agent".into()))?
            .clone();
        let role = self.role_of(&agent.role)?;
        if !self.capabilities.resolve(role)?.contains(tool.name()) {
            return Err(Error::PermissionDenied("ctx不在角色白名单".into()));
        }
        let specs = if matches!(tool, ContextTool::Memory | ContextTool::Note) {
            crate::knowledge::tools::specs()
        } else {
            crate::runner::context_specs()
        };
        let spec = specs
            .iter()
            .find(|spec| spec.name == tool.name())
            .ok_or_else(|| Error::Unknown(tool.name().into()))?;
        crate::schema::validate(&spec.input, arguments)?;
        let modifies = matches!(tool, ContextTool::Memory | ContextTool::Note)
            && !matches!(
                arguments["action"].as_str(),
                Some("get" | "read" | "list")
            );
        if modifies && !role.write {
            return Err(Error::PermissionDenied(
                "ctx修改需要角色写权限".into(),
            ));
        }
        let task = agent
            .current
            .and_then(|id| self.snapshot.execution(id))
            .or_else(|| {
                self.snapshot
                    .executions()
                    .filter(|task| task.assigned == Some(id))
                    .max_by_key(|task| task.id)
            })
            .ok_or_else(|| {
                Error::InvalidTransition("ctx需要已执行的任务来源".into())
            })?
            .clone();
        let run = task.attempts.last().copied().ok_or_else(|| {
            Error::InvalidTransition("ctx任务尚无原文执行来源".into())
        })?;
        let permission = if modifies {
            Permission::Write
        } else {
            spec.permission.clone()
        };
        if !self.role_allows(role, tool.name(), &permission)
            || !self.task_allows(task.id, tool.name(), &permission)
            || task.authority.as_ref().is_some_and(|tools| {
                !tools.iter().any(|name| name == tool.name())
            })
            || task.ceiling.as_ref().is_some_and(|ceiling| {
                !self.role_allows(ceiling, tool.name(), &permission)
            })
        {
            return Err(crate::permission::PermissionDenied::error(
                crate::permission::DenialKind::HardBoundary,
                self.snapshot.approval.revision,
            ));
        }
        let mut spec = spec.clone();
        spec.permission = permission;
        let call = ToolCall {
            id: format!("user-ctx-{}", self.snapshot.sequence),
            name: tool.name().into(),
            arguments: arguments.clone(),
        };
        // 显式用户命令已包含人工意图，仍受字段拒绝和角色硬边界约束。
        if let crate::permission::Decision::Deny(denial) = self
            .review_permission(
                (id, task.id, run),
                &agent.workspace,
                &spec,
                &call,
            )?
        {
            return Err(Error::PermissionRejected(denial));
        }
        Ok((agent, task, run))
    }
}
