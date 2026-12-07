//! 单写者持有默认值、稳定发布顺序及选择诊断。
use super::{ModelSelection, select};
use crate::{Error, EventKind, Id, Result, coordinator::Engine};
impl Engine {
    pub(crate) fn update_model_availability(&mut self, available: Vec<String>) {
        self.available_models = available;
        self.snapshot
            .notices
            .retain(|notice| notice != super::CONFIGURATION_GUIDE);
        if self.available_models.is_empty() {
            self.snapshot
                .notices
                .push(super::CONFIGURATION_GUIDE.into());
        }
        if let Some(default) = &self.snapshot.default_model
            && !self.available_models.contains(default)
            && !self.available_models.is_empty()
        {
            let warning = format!("默认模型 {default} 缺失，按发布顺序回退");
            if !self.snapshot.notices.contains(&warning) {
                self.snapshot.notices.push(warning);
            }
        }
        for alias in &self.available_models {
            self.models.entry(alias.clone()).or_insert_with(|| {
                crate::components::model::client(
                    self.client.application(),
                    alias,
                )
            });
        }
    }
    pub(crate) fn select_model(
        &self,
        requested: Option<&str>,
    ) -> Result<ModelSelection> {
        select(
            requested,
            self.snapshot.default_model.as_deref(),
            &self.available_models,
        )
    }
    pub(crate) fn record_model_choice(
        &mut self,
        agent: Id,
        choice: ModelSelection,
    ) {
        if choice
            .requested
            .as_ref()
            .is_some_and(|id| id != &choice.resolved)
        {
            self.snapshot.notices.push(format!(
                "模型 {} 缺失，选择 {}（{}）",
                choice.requested.as_deref().unwrap_or(""),
                choice.resolved,
                choice.reason,
            ));
        }
        self.snapshot.model_selections.insert(agent, choice);
    }
    pub(crate) fn resolve_agent_model(&mut self, agent: Id) -> Result<()> {
        let owner = self
            .snapshot
            .agents
            .get(&agent)
            .ok_or_else(|| Error::Unknown("agent".into()))?;
        if owner.backend.is_some() {
            return Ok(());
        }
        let choice = self.select_model(Some(&owner.model))?;
        if owner.model != choice.resolved {
            let owner = self.snapshot.agents.get_mut(&agent).unwrap();
            owner.model = choice.resolved.clone();
            owner.revision += 1;
            self.record_model_choice(agent, choice);
            self.publish(EventKind::Changed);
        }
        Ok(())
    }
}
