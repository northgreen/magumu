//! 冻结来源后的纯装饰；计算任务只持有本次请求的数据。
use super::*;
use magumu_context::InstructionSnapshotExt;
use magumu_run_controller::instructions::{
    InstructionInventory, InstructionSource,
};

/// Shared instruction inputs without changing the projection's history payload.
pub(super) trait ProjectionInput: Send + 'static {
    fn workspace(&self) -> &protocol::PathValue;
    fn session_id(&self) -> Id;
    fn role(&self) -> Option<&str>;
    fn model(&self) -> &str;
    fn system(&self) -> &PromptInstructions;
    fn system_mut(&mut self) -> &mut PromptInstructions;
    fn payload_bytes(&self) -> Result<usize>;
}

impl ProjectionInput for Projection {
    fn workspace(&self) -> &protocol::PathValue {
        &self.workspace
    }
    fn session_id(&self) -> Id {
        self.session.id
    }
    fn role(&self) -> Option<&str> {
        self.role.as_deref()
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn system(&self) -> &PromptInstructions {
        &self.system
    }
    fn system_mut(&mut self) -> &mut PromptInstructions {
        &mut self.system
    }
    fn payload_bytes(&self) -> Result<usize> {
        self.compute_payload_bytes()
    }
}

impl ProjectionInput for WindowProjection {
    fn workspace(&self) -> &protocol::PathValue {
        &self.workspace
    }
    fn session_id(&self) -> Id {
        self.work.session
    }
    fn role(&self) -> Option<&str> {
        self.role.as_deref()
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn system(&self) -> &PromptInstructions {
        &self.system
    }
    fn system_mut(&mut self) -> &mut PromptInstructions {
        &mut self.system
    }
    fn payload_bytes(&self) -> Result<usize> {
        self.compute_payload_bytes()
    }
}

pub(super) struct Decoration<T> {
    pub input: T,
    pub published: super::super::service::PromptSnapshot,
    pub skills: super::super::skills::Snapshot,
    pub language: Option<String>,
}
impl<T: ProjectionInput> Decoration<T> {
    pub fn payload_bytes(&self) -> Result<usize> {
        let snapshot = &self.published.instructions;
        let mut bytes = self
            .input
            .payload_bytes()?
            .saturating_add(std::mem::size_of::<Self>())
            .saturating_add(snapshot.digest.capacity())
            .saturating_add(storage(&snapshot.sections))
            .saturating_add(storage(&snapshot.sources))
            .saturating_add(storage(&self.skills.skills))
            .saturating_add(storage(&self.skills.conflicts));
        for section in &snapshot.sections {
            bytes = bytes
                .saturating_add(section.text.capacity())
                .saturating_add(source_bytes(&section.source));
        }
        for source in &snapshot.sources {
            bytes = bytes.saturating_add(source_bytes(source));
        }
        if let Some(role) = &self.published.role {
            bytes = bytes.saturating_add(storage(role));
            for section in role {
                bytes = bytes.saturating_add(section_bytes(section));
            }
        }
        if let Some(model) = &self.published.model {
            bytes = bytes.saturating_add(storage(&model.sources));
            if let Some(section) = &model.section {
                bytes = bytes.saturating_add(section_bytes(section));
            }
            for source in &model.sources {
                bytes = bytes.saturating_add(source_bytes(source));
            }
        }
        for skill in &self.skills.skills {
            bytes = bytes
                .saturating_add(std::mem::size_of_val(skill))
                .saturating_add(skill.name.capacity())
                .saturating_add(skill.description.capacity())
                .saturating_add(skill.location.capacity());
        }
        for conflict in &self.skills.conflicts {
            bytes = bytes
                .saturating_add(std::mem::size_of::<String>())
                .saturating_add(conflict.capacity());
        }
        Ok(bytes
            .saturating_add(self.language.as_ref().map_or(0, String::capacity)))
    }
    pub fn apply(self) -> (T, InstructionInventory) {
        let Self {
            mut input,
            published,
            skills,
            language,
        } = self;
        let snapshot = published.instructions;
        let system = input.system_mut();
        if let Some(role) = published.role {
            system.role = role;
        }
        let mut model_sources = Vec::new();
        if let Some(selection) = published.model {
            system.model = selection.section.into_iter().collect();
            model_sources = selection.sources;
        }
        snapshot.apply_to(system);
        let skill_text = skills.system();
        system
            .skills
            .push(magumu_run_controller::InstructionSection {
                source: "app.skills:catalog".into(),
                digest: super::super::configuration::digest(
                    skill_text.as_bytes(),
                ),
                text: skill_text,
            });
        if let (Some(runtime), Some(language)) = (&mut system.runtime, language)
        {
            runtime.language = language;
        }
        let mut inventory = snapshot.inventory_for_prompt(system);
        if !model_sources.is_empty() {
            let position = inventory
                .sources
                .iter()
                .position(|source| source.scope == "model")
                .unwrap_or(system.host.len());
            inventory.sources.retain(|source| source.scope != "model");
            inventory.sources.splice(position..position, model_sources);
        }
        (input, inventory)
    }
}

fn storage<T>(values: &Vec<T>) -> usize {
    values.capacity().saturating_mul(std::mem::size_of::<T>())
}

fn section_bytes(section: &magumu_run_controller::InstructionSection) -> usize {
    std::mem::size_of_val(section)
        .saturating_add(section.source.capacity())
        .saturating_add(section.digest.capacity())
        .saturating_add(section.text.capacity())
}
fn source_bytes(source: &InstructionSource) -> usize {
    std::mem::size_of_val(source)
        .saturating_add(source.path.capacity())
        .saturating_add(
            source.canonical_path.as_ref().map_or(0, String::capacity),
        )
        .saturating_add(source.scope.capacity())
        .saturating_add(source.status.capacity())
        .saturating_add(source.digest.capacity())
}
