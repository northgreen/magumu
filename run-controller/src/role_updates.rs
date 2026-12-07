//! 角色图以候选方式重算，全部校验通过后在 Actor 内原子发布。
use crate::PromptInstructionsExt;
use crate::{
    Error, Id, Result, Role, coordinator::Engine, declarations::AgentSettings,
};

impl Engine {
    /// 保留配置角色顺序，按身份合入当前有效值；新增角色追加。
    fn current_role_settings(&self) -> AgentSettings {
        let mut candidate = self.config.clone();
        for role in &mut candidate.roles {
            if let Some(current) = self.snapshot.roles.get(&role.name) {
                role.clone_from(current);
            }
        }
        for (name, role) in &self.snapshot.roles {
            if !candidate.roles.iter().any(|known| &known.name == name) {
                candidate.roles.push(role.clone());
            }
        }
        candidate
    }

    pub(crate) fn update_inherited_role(&mut self, role: Role) -> Result<Id> {
        let mut candidate = self.current_role_settings();
        candidate.replace_role(role)?;
        self.commit_role_settings(candidate)
    }

    pub(crate) fn update_role_prompt(
        &mut self,
        name: &str,
        prompt: String,
    ) -> Result<Id> {
        let mut candidate = self.current_role_settings();
        candidate.patch_role_prompt(name, prompt)?;
        self.commit_role_settings(candidate)
    }

    fn commit_role_settings(&mut self, candidate: AgentSettings) -> Result<Id> {
        for role in &candidate.roles {
            role.validate()?;
            self.capabilities.resolve(role)?;
            if role.system_prompt.trim().is_empty() {
                return Err(Error::Configuration(
                    "resolve prompt file before role update".into(),
                ));
            }
        }
        self.check_approval_revision()?;
        let roles = candidate
            .roles
            .iter()
            .map(|role| (role.name.clone(), role.clone()))
            .collect();
        let previous_roles = std::mem::replace(&mut self.snapshot.roles, roles);
        let previous_config = std::mem::replace(&mut self.config, candidate);
        if let Err(error) = self.refresh_approval_policy() {
            self.snapshot.roles = previous_roles;
            self.config = previous_config;
            return Err(error);
        }
        // 已有角色正文保留至显式重载，新角色先发布自己的初始快照。
        for (name, role) in &self.snapshot.roles {
            self.role_prompts
                .entry(name.clone())
                .or_insert_with(|| crate::PromptInstructions::for_role(role));
        }
        for dedicated in &mut self.snapshot.dedicated_roles {
            if let Some(role) = self.snapshot.roles.get(&dedicated.role.name) {
                dedicated.role = role.clone();
            }
        }
        Ok(0)
    }
}
