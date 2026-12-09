//! 独立Agent与专属角色在同一个Actor事务提交，创建域持续参与实时授权。
use crate::agent_creation::{
    CreateAgentRequest, CreatedAgentGrant, DedicatedRole, candidate_role,
    selected_role,
};
use crate::coordinator::Engine;
use crate::*;

impl Engine {
    pub(crate) async fn create_independent_agent(
        &mut self,
        request: CreateAgentRequest,
        grant: Option<CreatedAgentGrant>,
    ) -> Result<Id> {
        let parent = match &grant {
            Some(grant) => grant.ceiling.clone(),
            None => {
                let (mut role, _) =
                    candidate_role(&request.role, &self.snapshot.roles)?;
                role.manage = true;
                role
            }
        };
        let (role, dedicated) = selected_role(
            &request,
            &self.snapshot.roles,
            &parent,
            &self.capabilities,
        )?;
        let workspace = std::path::PathBuf::try_from(request.workspace)
            .map_err(|error| Error::InvalidArguments(error.to_string()))?;
        let cancel = match &grant {
            Some(grant) => {
                let run = self
                    .snapshot
                    .execution(grant.source_execution)
                    .and_then(|execution| execution.attempts.last())
                    .ok_or(Error::Cancelled)?;
                self.controls
                    .get(run)
                    .ok_or(Error::Cancelled)?
                    .cancel
                    .child_token()
            }
            None => self.client.application().cancellation(),
        };
        // 创建前的所有业务校验先完成，随后同步装配且不暴露中间检查点。
        let previous_config = self.config.clone();
        if dedicated {
            let mut candidate = self.config.clone();
            candidate.replace_role(role.clone())?;
            for current in &candidate.roles {
                current.validate()?;
                self.capabilities.resolve(current)?;
            }
            self.config = candidate;
            self.snapshot.roles.insert(role.name.clone(), role.clone());
        }
        let sequence = self.snapshot.sequence;
        let checkpoints = self.checkpoints.len();
        let outgoing = self.outgoing.len();
        let result = self
            .command_create_agent_with_cancel(
                request.name,
                role.name.clone(),
                request.model,
                workspace,
                cancel,
            )
            .await;
        let id = match result {
            Ok(id) => id,
            Err(error) => {
                if dedicated {
                    self.snapshot.roles.remove(&role.name);
                    self.config = previous_config;
                }
                return Err(error);
            }
        };
        self.checkpoints.truncate(checkpoints);
        self.outgoing.truncate(outgoing);
        self.snapshot.sequence = sequence;
        if dedicated {
            self.role_prompts
                .insert(role.name.clone(), PromptInstructions::for_role(&role));
            self.snapshot.dedicated_roles.push(DedicatedRole { role });
        }
        if let Some(grant) = grant {
            self.snapshot.created_agents.insert(id, grant);
        }
        self.publish(EventKind::Changed);
        Ok(id)
    }

    /// 创建者和历史执行继续约束新主体，父Run结束不改变新主体生命周期。
    pub(crate) fn created_agent_allows_in_directory(
        &self,
        agent: Id,
        tool: &str,
        permission: &Permission,
        directory: &crate::capability::Directory,
    ) -> bool {
        let Some(grant) = self.snapshot.created_agents.get(&agent) else {
            return true;
        };
        if grant.creator >= agent {
            return false;
        }
        let Some(parent) = self.snapshot.agents.get(&grant.creator) else {
            return false;
        };
        let Some(role) = self.snapshot.roles.get(&parent.role) else {
            return false;
        };
        let allows = |role: &Role| {
            directory.resolve(role).is_ok_and(|selection| {
                role.allows(&selection, tool, permission)
            })
        };
        allows(&grant.ceiling)
            && allows(role)
            && self.task_allows_in_directory(
                grant.source_execution,
                tool,
                permission,
                directory,
            )
            && self.created_agent_allows_in_directory(
                grant.creator,
                tool,
                permission,
                directory,
            )
    }
}
