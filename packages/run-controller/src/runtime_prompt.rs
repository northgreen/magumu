pub use magumu_context::runtime_prompt::*;

pub(crate) fn model_layers(
    config: &crate::AgentSettings,
) -> std::collections::BTreeMap<String, Vec<crate::InstructionSection>> {
    config
        .providers
        .iter()
        .flat_map(|provider| {
            provider.models.iter().map(|model| {
                let identity = provider.model_id(model);
                let section = config
                    .model_prompt_overrides
                    .get(&identity)
                    .cloned()
                    .or_else(|| model_section(&model.model));
                (identity, section.into_iter().collect())
            })
        })
        .collect()
}
