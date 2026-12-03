//! KeymapService的定义权威；Desktop只持编译快照和视图输入状态
use super::{Binding, Config, Keymaps};
use magumu_orchestration::Result;
use std::collections::BTreeMap;
#[derive(Clone)]
pub(crate) struct Directory {
    pub user: Config,
    pub local: BTreeMap<String, (composition_core::BindingId, Config)>,
    pub compiled: Keymaps,
    pub generation: u64,
}
impl Default for Directory {
    fn default() -> Self {
        let config = super::defaults();
        Self {
            user: Config::default(),
            local: BTreeMap::new(),
            compiled: Keymaps::compile(config).expect("内置Keymap有效"),
            generation: 0,
        }
    }
}
impl Directory {
    pub fn compile(
        &mut self,
        commands: &[crate::SlashCommand],
    ) -> Result<Keymaps> {
        let mut config = super::defaults();
        let mut sources = vec![config.clone()];
        for (_, contribution) in self.local.values() {
            sources.push(contribution.clone());
            config.overlay(contribution.clone());
        }
        sources.push(self.user.clone());
        config.overlay(self.user.clone());
        for command in commands {
            if let Some(shortcut) = &command.shortcut {
                let keys = vec![shortcut.clone()];
                if !config.global.iter().any(|binding| {
                    binding.keys.starts_with(&keys)
                        || keys.starts_with(&binding.keys)
                }) {
                    let mut binding = Binding::action(
                        &[shortcut],
                        &format!("command:{}", command.name),
                    );
                    binding.origin = format!(
                        "command:{}@{}",
                        command.name, command.generation
                    );
                    config.global.push(binding);
                }
            }
        }
        let mut compiled = Keymaps::compile(config)?;
        compiled.record_sources(&sources);
        self.compiled = compiled.clone();
        self.generation = self.generation.wrapping_add(1);
        Ok(compiled)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replaced_default_remains_in_the_effective_directory_as_shadowed() {
        let mut directory = Directory {
            user: serde_json::from_value(serde_json::json!({
                "global":[{"keys":["Ctrl+d"],"action":"ui.quit","hint":"用户退出"}]
            }))
            .unwrap(),
            ..Default::default()
        };
        directory.user.tag("user");
        directory.user.normalize_contribution().unwrap();
        let compiled = directory.compile(&[]).unwrap();
        let rows =
            compiled.binding_entries(&super::super::InputState::default());
        assert!(rows.iter().any(
            |r| r.binding.hint == "用户退出" && r.binding.origin == "user"
        ));
        assert!(rows.iter().any(|r| r.binding.keys == ["Ctrl+d"]
            && r.binding.origin == "builtin"
            && matches!(r.status, super::super::BindingStatus::Shadowed(_))));
    }
}
