//! KeymapService的定义权威；Desktop只持编译快照和视图输入状态
use super::{Binding, Config, Keymaps};
use magumu_agent::Result;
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
    pub fn compile(&mut self, commands: &[crate::SlashCommand]) -> Result<Keymaps> {
        let mut config = super::defaults();
        for (_, contribution) in self.local.values() {
            config.overlay(contribution.clone());
        }
        config.overlay(self.user.clone());
        for command in commands {
            if let Some(shortcut) = &command.shortcut {
                let keys = vec![shortcut.clone()];
                if !config.global.iter().any(|binding| {
                    binding.keys.starts_with(&keys) || keys.starts_with(&binding.keys)
                }) {
                    let mut binding =
                        Binding::action(&[shortcut], &format!("command:{}", command.name));
                    binding.origin = format!("command:{}@{}", command.name, command.generation);
                    config.global.push(binding);
                }
            }
        }
        let compiled = Keymaps::compile(config)?;
        self.compiled = compiled.clone();
        self.generation = self.generation.wrapping_add(1);
        Ok(compiled)
    }
}
