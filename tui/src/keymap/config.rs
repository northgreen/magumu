use super::{key_name, parse_key};
use next_agent::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.keymap.config", version = 2)]
pub struct Config {
    pub version: u32,
    #[serde(default)]
    pub prefix_timeout_ms: Option<u64>,
    #[serde(default)]
    pub global: Vec<Binding>,
    #[serde(default)]
    pub modes: BTreeMap<String, Mode>,
    #[serde(default)]
    pub buffers: Vec<BufferRule>,
    #[serde(default)]
    pub hydras: BTreeMap<String, Hydra>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            prefix_timeout_ms: None,
            global: vec![],
            modes: BTreeMap::new(),
            buffers: vec![],
            hydras: BTreeMap::new(),
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.keymap.mode", version = 2)]
pub struct Mode {
    pub input: Option<InputBehavior>,
    pub extends: Vec<String>,
    pub bindings: Vec<Binding>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.keymap.input_behavior", version = 2)]
pub enum InputBehavior {
    Text,
    Ignore,
    Palette,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.keymap.buffer_rule", version = 2)]
pub struct BufferRule {
    #[serde(default)]
    pub minor_modes: Vec<String>,
    pub buffer: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub bindings: Vec<Binding>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.keymap.hydra", version = 2)]
pub struct Hydra {
    pub title: String,
    pub scope: String,
    #[serde(default)]
    pub heads: Vec<Binding>,
    #[serde(default = "consume")]
    pub unknown: String,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}
fn consume() -> String {
    "exit_consume".into()
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Binding {
    pub when: When,
    #[serde(skip)]
    pub origin: String,
    #[serde(default = "one")]
    pub version: u32,
    pub keys: Vec<String>,
    pub action: Option<String>,
    pub args: serde_json::Value,
    pub hydra: Option<String>,
    pub mode: Option<String>,
    pub consume: bool,
    pub unbind: bool,
    pub hint: String,
    pub after: Option<String>,
}
fn one() -> u32 {
    1
}
impl Default for Binding {
    fn default() -> Self {
        Self {
            origin: String::new(),
            when: When::default(),
            version: 1,
            keys: vec![],
            action: None,
            args: serde_json::Value::Null,
            hydra: None,
            mode: None,
            consume: false,
            unbind: false,
            hint: String::new(),
            after: None,
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.keymap.when", version = 2)]
pub struct When {
    pub editable: Option<bool>,
    pub modal: Option<bool>,
    pub agent: Option<bool>,
    pub mode: Option<String>,
}
impl When {
    pub fn matches(&self, context: &super::Context) -> bool {
        self.editable.is_none_or(|value| value == context.editable)
            && self.modal.is_none_or(|value| value == context.modal)
            && self.agent.is_none_or(|value| value == context.has_agent)
            && self.mode.as_ref().is_none_or(|mode| mode == &context.mode)
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Action(String, serde_json::Value),
    Hydra(String),
    Mode(String),
    Consume,
    Unbind,
}
impl Binding {
    pub fn action(keys: &[&str], action: &str) -> Self {
        Self {
            origin: "builtin".into(),
            keys: keys.iter().map(|key| (*key).into()).collect(),
            action: Some(action.into()),
            ..Self::default()
        }
    }
    pub fn target(&self) -> Result<Target> {
        if usize::from(self.action.is_some())
            + usize::from(self.hydra.is_some())
            + usize::from(self.mode.is_some())
            + usize::from(self.consume)
            + usize::from(self.unbind)
            != 1
        {
            return Err(Error::Configuration("绑定必须恰有一种目标".into()));
        }
        Ok(if let Some(action) = &self.action {
            Target::Action(
                if self.version > 1 {
                    format!("{action}@{}", self.version)
                } else {
                    action.clone()
                },
                self.args.clone(),
            )
        } else if let Some(hydra) = &self.hydra {
            Target::Hydra(hydra.clone())
        } else if let Some(mode) = &self.mode {
            Target::Mode(mode.clone())
        } else if self.consume {
            Target::Consume
        } else {
            Target::Unbind
        })
    }
    pub fn normalize(&mut self) -> Result<()> {
        if self.keys.iter().any(|key| key.len() > 128)
            || self.hint.len() > 256
            || crate::components::data_tree::size(&self.args) > 65_536
        {
            return Err(Error::Configuration("绑定键名/提示/参数超过限制".into()));
        }
        if self.version == 0
            || self
                .action
                .as_ref()
                .is_some_and(|action| action.contains('@'))
        {
            return Err(Error::Configuration("动作版本须大于0，身份不能含@".into()));
        }
        if self.keys.is_empty() || self.keys.len() > 8 {
            return Err(Error::Configuration("序列长度须为1–8".into()));
        }
        for key in &mut self.keys {
            *key = key_name(parse_key(key)?);
        }
        self.target()?;
        if self
            .after
            .as_deref()
            .is_some_and(|after| !matches!(after, "stay" | "exit"))
        {
            return Err(Error::Configuration(
                "after须为stay或exit；跳转使用hydra目标".into(),
            ));
        }
        Ok(())
    }
}
impl Config {
    pub fn normalize_contribution(&mut self) -> Result<()> {
        let lists = std::iter::once(&mut self.global)
            .chain(self.modes.values_mut().map(|mode| &mut mode.bindings))
            .chain(self.buffers.iter_mut().map(|rule| &mut rule.bindings))
            .chain(self.hydras.values_mut().map(|hydra| &mut hydra.heads));
        for list in lists {
            let mut seen = BTreeSet::new();
            for binding in list {
                binding.normalize()?;
                if !seen.insert(binding.keys.clone()) {
                    return Err(Error::Configuration("同一来源重复键序列".into()));
                }
            }
        }
        Ok(())
    }
    pub fn tag(&mut self, origin: &str) {
        for binding in self
            .global
            .iter_mut()
            .chain(self.modes.values_mut().flat_map(|mode| &mut mode.bindings))
            .chain(self.buffers.iter_mut().flat_map(|rule| &mut rule.bindings))
            .chain(self.hydras.values_mut().flat_map(|hydra| &mut hydra.heads))
        {
            if binding.origin.is_empty() {
                binding.origin = origin.into();
            }
        }
    }
    pub fn validate(&mut self) -> Result<()> {
        if self.global.iter().any(|binding| {
            binding
                .action
                .as_deref()
                .is_some_and(|action| matches!(action, "ui.quit" | "ui.cancel"))
                && binding.when != When::default()
        }) {
            return Err(Error::Configuration("安全入口不能附加上下文条件".into()));
        }
        if super::sizing::config(self) > 2_097_152 {
            return Err(Error::Configuration("Keymap定义超过2MiB".into()));
        }
        if self.prefix_timeout_ms == Some(0)
            || self.modes.len() > 128
            || self.hydras.len() > 128
            || self.buffers.len() > 512
            || self.global.len() > 512
        {
            return Err(Error::Configuration("Keymap规模或前缀超时超限".into()));
        }
        let mut seen_buffers = BTreeSet::new();
        for buffer in &self.buffers {
            if buffer
                .minor_modes
                .iter()
                .any(|mode| !self.modes.contains_key(mode))
            {
                return Err(Error::Configuration("未知附加Mode".into()));
            }
            if !seen_buffers.insert(buffer.buffer.clone()) {
                return Err(Error::Configuration("重复Buffer规则".into()));
            }
        }
        if self.version != 1 {
            return Err(Error::Configuration("keymap.version必须为1".into()));
        }
        let mut lists = vec![&mut self.global];
        for mode in self.modes.values_mut() {
            lists.push(&mut mode.bindings);
        }
        for buffer in &mut self.buffers {
            if buffer.buffer.is_empty() {
                return Err(Error::Configuration("Buffer键不能为空".into()));
            }
            lists.push(&mut buffer.bindings);
        }
        for hydra in self.hydras.values_mut() {
            if !matches!(hydra.scope.as_str(), "buffer_view" | "tab" | "desktop")
                || !matches!(
                    hydra.unknown.as_str(),
                    "exit_consume" | "exit_and_reprocess"
                )
                || hydra.timeout_ms == Some(0)
            {
                return Err(Error::Configuration("无效Hydra作用域/退出策略/超时".into()));
            }
            lists.push(&mut hydra.heads);
        }
        for list in lists {
            if list.len() > 512 {
                return Err(Error::Configuration("单个Keymap最多512条绑定".into()));
            }
            let mut keys = BTreeSet::new();
            for binding in list {
                binding.normalize()?;
                if !keys.insert(binding.keys.clone()) {
                    return Err(Error::Configuration(format!(
                        "重复键序列：{:?}",
                        binding.keys
                    )));
                }
            }
        }
        for name in self.modes.keys() {
            self.visit(name, &mut BTreeSet::new(), 0)?;
        }
        for binding in self
            .global
            .iter()
            .chain(self.modes.values().flat_map(|mode| &mode.bindings))
            .chain(self.buffers.iter().flat_map(|rule| &rule.bindings))
            .chain(self.hydras.values().flat_map(|hydra| &hydra.heads))
        {
            if binding
                .when
                .mode
                .as_ref()
                .is_some_and(|mode| !self.modes.contains_key(mode))
            {
                return Err(Error::Configuration("条件引用未知Mode".into()));
            }
            match binding.target()? {
                Target::Hydra(name) if !self.hydras.contains_key(&name) => {
                    return Err(Error::Configuration(format!("未知Hydra：{name}")));
                }
                Target::Mode(name) if !self.modes.contains_key(&name) => {
                    return Err(Error::Configuration(format!("未知Mode：{name}")));
                }
                _ => {}
            }
        }
        for buffer in &self.buffers {
            if buffer
                .mode
                .as_ref()
                .is_some_and(|mode| !self.modes.contains_key(mode))
            {
                return Err(Error::Configuration("Buffer默认Mode不存在".into()));
            }
        }
        Ok(())
    }
    fn visit(&self, name: &str, path: &mut BTreeSet<String>, depth: usize) -> Result<()> {
        if depth > 32 || !path.insert(name.into()) {
            return Err(Error::Configuration("Mode继承循环或过深".into()));
        }
        let mode = self
            .modes
            .get(name)
            .ok_or_else(|| Error::Configuration(format!("未知Mode：{name}")))?;
        for parent in &mode.extends {
            self.visit(parent, path, depth + 1)?;
        }
        path.remove(name);
        Ok(())
    }
    pub fn overlay(&mut self, other: Config) {
        if other.prefix_timeout_ms.is_some() {
            self.prefix_timeout_ms = other.prefix_timeout_ms;
        }
        fn merge(target: &mut Vec<Binding>, source: Vec<Binding>) {
            for binding in source {
                target.retain(|old| old.keys != binding.keys);
                target.push(binding);
            }
        }
        merge(&mut self.global, other.global);
        for (name, mode) in other.modes {
            let target = self.modes.entry(name).or_default();
            if mode.input.is_some() {
                target.input = mode.input;
            }
            if !mode.extends.is_empty() {
                target.extends = mode.extends;
            }
            merge(&mut target.bindings, mode.bindings);
        }
        for rule in other.buffers {
            if let Some(target) = self
                .buffers
                .iter_mut()
                .find(|old| old.buffer == rule.buffer)
            {
                if !rule.minor_modes.is_empty() {
                    target.minor_modes = rule.minor_modes;
                }
                if rule.mode.is_some() {
                    target.mode = rule.mode;
                }
                merge(&mut target.bindings, rule.bindings);
            } else {
                self.buffers.push(rule);
            }
        }
        self.hydras.extend(other.hydras);
    }
}
