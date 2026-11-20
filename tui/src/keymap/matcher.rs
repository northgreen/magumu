//! 编译规则上的本地按键匹配，不调用动作实现或外部组件
//!
//! 规则树共享，半截序列/Hydra归窗口输入状态；上下文变化使无效序列退出。
//! 完整绑定不能同时作为前缀，避免靠延时猜测用户是执行还是继续输入
use super::{Binding, Config, Target, key_name};
use crossterm::event::KeyEvent;
use next_agent::{Error, Result};
use std::{collections::BTreeMap, time::Instant};
#[derive(Clone, Debug, PartialEq, Eq)]
/// 本次按键的焦点与模式快照，只用于匹配，不构成业务授权凭据
pub struct Context {
    pub editable: bool,
    pub has_agent: bool,
    pub window: u64,
    pub buffer: u64,
    pub tab: u64,
    pub key: String,
    pub mode: String,
    pub transient: Option<String>,
    pub modal: bool,
}
#[derive(Clone, Default)]
struct Node {
    children: BTreeMap<String, Node>,
    binding: Option<Binding>,
}
impl Node {
    fn enabled(&self, context: &Context) -> bool {
        self.binding
            .as_ref()
            .is_some_and(|binding| binding.when.matches(context))
            || self.children.values().any(|child| child.enabled(context))
    }
    fn compile(bindings: &[Binding]) -> Result<Self> {
        let mut root = Self::default();
        for binding in bindings {
            let mut node = &mut root;
            for key in &binding.keys {
                if node.binding.is_some() {
                    return Err(Error::Configuration("完整绑定不能同时作为前缀".into()));
                }
                node = node.children.entry(key.clone()).or_default();
            }
            if !node.children.is_empty() {
                return Err(Error::Configuration("前缀不能同时绑定完整动作".into()));
            }
            node.binding = Some(binding.clone());
        }
        Ok(root)
    }
    fn at(&self, keys: &[String]) -> Option<&Node> {
        let mut node = self;
        for key in keys {
            node = node.children.get(key)?;
        }
        Some(node)
    }
}
#[derive(Clone)]
pub struct Keymaps {
    pub config: Config,
    global: Node,
    modes: BTreeMap<String, Node>,
    buffers: BTreeMap<String, Node>,
    hydras: BTreeMap<String, Node>,
}
#[derive(Clone, Default)]
pub struct InputState {
    generation: u64,
    pending_since: Option<Instant>,
    pub pending: Vec<String>,
    pub hydra: Option<String>,
    pub modes: BTreeMap<(u64, u64), String>,
    context: Option<Context>,
    layer: Option<String>,
    entered: Option<Instant>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Resolution {
    Cancelled(String),
    Target(Target),
    Pending(String),
    Consumed,
    Unbound,
}
impl InputState {
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending.clear();
        self.pending_since = None;
        self.layer = None;
        self.hydra = None;
        self.entered = None;
    }
    pub fn cancel(&mut self) {
        self.reset();
    }
}
impl Keymaps {
    pub fn input(&self, mode: &str) -> super::InputBehavior {
        let mut layers = vec![];
        self.inherited(mode, &mut layers);
        layers
            .iter()
            .filter_map(|layer| layer.strip_prefix("mode:"))
            .find_map(|name| self.config.modes.get(name).and_then(|mode| mode.input))
            .unwrap_or(super::InputBehavior::Ignore)
    }
    pub fn describe(&self, state: &InputState, key: KeyEvent) -> Vec<String> {
        if !state.pending.is_empty() {
            let mut sequence = state.pending.clone();
            sequence.push(key_name(key));
            let layer = state.layer.as_deref().unwrap_or("");
            return vec![match self.node(layer).and_then(|node| node.at(&sequence)) {
                Some(node) => {
                    if let Some(binding) = &node.binding {
                        format!(
                            "有效 · {layer} · {} · {:?}",
                            binding.origin,
                            binding.target()
                        )
                    } else {
                        format!("有效 · {layer} · 序列前缀")
                    }
                }
                None => "未知后续键；会取消序列".into(),
            }];
        }
        let Some(ctx) = &state.context else {
            return vec!["尚无焦点输入上下文".into()];
        };
        let stroke = key_name(key);
        let mut layers = vec![];
        if let Some(hydra) = &state.hydra {
            layers.push(format!("hydra:{hydra}"));
        }
        if let Some(transient) = &ctx.transient {
            self.inherited(transient, &mut layers);
        }
        layers.push(format!("buffer:{}", ctx.key));
        if let Some(rule) = self
            .config
            .buffers
            .iter()
            .find(|rule| rule.buffer == ctx.key)
        {
            for mode in &rule.minor_modes {
                self.inherited(mode, &mut layers);
            }
        }
        self.inherited(&self.mode(state, ctx), &mut layers);
        layers.push("global".into());
        let safety = self.config.global.iter().find(|binding| {
            binding.keys == [stroke.clone()]
                && binding
                    .action
                    .as_deref()
                    .is_some_and(|action| matches!(action, "ui.quit" | "ui.cancel"))
        });
        let mut results = vec![];
        let mut selected = false;
        if let Some(binding) = safety {
            results.push(format!(
                "安全入口 · {} · {:?}",
                binding.origin,
                binding.target()
            ));
            selected = true;
        }
        for layer in layers {
            if let Some(node) = self
                .node(&layer)
                .and_then(|node| node.children.get(&stroke))
            {
                let enabled = node.enabled(ctx);
                let label = if !enabled {
                    "条件不成立"
                } else if selected {
                    "被遮蔽"
                } else {
                    "有效"
                };
                if let Some(binding) = &node.binding {
                    results.push(format!(
                        "{label} · {layer} · {} · {:?}",
                        binding.origin,
                        binding.target()
                    ));
                    if enabled && !binding.unbind {
                        selected = true;
                    }
                } else {
                    results.push(format!("{label} · {layer} · 序列前缀"));
                    selected |= enabled;
                }
            }
        }
        if results.is_empty() {
            results.push(format!(
                "无显式绑定 · Mode {} 默认输入",
                self.mode(state, ctx)
            ));
        }
        results
    }
    pub fn expire(&self, state: &mut InputState) -> bool {
        let expired = state
            .hydra
            .as_ref()
            .and_then(|name| self.config.hydras.get(name))
            .and_then(|hydra| hydra.timeout_ms)
            .is_some_and(|timeout| {
                state
                    .entered
                    .is_some_and(|start| start.elapsed().as_millis() >= u128::from(timeout))
            })
            || self.config.prefix_timeout_ms.is_some_and(|timeout| {
                state
                    .pending_since
                    .is_some_and(|start| start.elapsed().as_millis() >= u128::from(timeout))
            });
        if expired {
            state.reset();
        }
        expired
    }
    pub fn compile(mut config: Config) -> Result<Self> {
        config.validate()?;
        let global = Node::compile(&config.global)?;
        let modes = config
            .modes
            .iter()
            .map(|(name, mode)| Ok((name.clone(), Node::compile(&mode.bindings)?)))
            .collect::<Result<_>>()?;
        let buffers = config
            .buffers
            .iter()
            .map(|rule| Ok((rule.buffer.clone(), Node::compile(&rule.bindings)?)))
            .collect::<Result<_>>()?;
        let hydras = config
            .hydras
            .iter()
            .map(|(name, hydra)| Ok((name.clone(), Node::compile(&hydra.heads)?)))
            .collect::<Result<_>>()?;
        Ok(Self {
            config,
            global,
            modes,
            buffers,
            hydras,
        })
    }
    pub fn mode(&self, state: &InputState, ctx: &Context) -> String {
        state
            .modes
            .get(&(ctx.window, ctx.buffer))
            .cloned()
            .or_else(|| {
                self.config
                    .buffers
                    .iter()
                    .find(|rule| rule.buffer == ctx.key)
                    .and_then(|rule| rule.mode.clone())
            })
            .unwrap_or_else(|| ctx.mode.clone())
    }
    fn inherited(&self, name: &str, layers: &mut Vec<String>) {
        let key = format!("mode:{name}");
        if layers.contains(&key) {
            return;
        }
        layers.push(key);
        if let Some(mode) = self.config.modes.get(name) {
            for parent in &mode.extends {
                self.inherited(parent, layers);
            }
        }
    }
    fn node(&self, layer: &str) -> Option<&Node> {
        if layer == "global" {
            Some(&self.global)
        } else if let Some(name) = layer.strip_prefix("mode:") {
            self.modes.get(name)
        } else if let Some(name) = layer.strip_prefix("buffer:") {
            self.buffers.get(name)
        } else if let Some(name) = layer.strip_prefix("hydra:") {
            self.hydras.get(name)
        } else {
            None
        }
    }
    pub fn reconcile(&self, state: &mut InputState, ctx: Context) {
        if let Some(old) = &state.context {
            let changed = old.window != ctx.window
                || old.buffer != ctx.buffer
                || old.tab != ctx.tab
                || old.modal != ctx.modal;
            if changed {
                state.generation = state.generation.wrapping_add(1);
                state.pending.clear();
                state.layer = None;
                if let Some(hydra) = state
                    .hydra
                    .as_ref()
                    .and_then(|name| self.config.hydras.get(name))
                    && (ctx.modal
                        || hydra.scope == "buffer_view"
                        || hydra.scope == "tab" && old.tab != ctx.tab)
                {
                    state.hydra = None;
                }
            }
        }
        state.context = Some(ctx.clone());
    }
    pub fn resolve(&self, state: &mut InputState, mut ctx: Context, key: KeyEvent) -> Resolution {
        ctx.mode = self.mode(state, &ctx);
        self.expire(state);
        self.reconcile(state, ctx.clone());
        let stroke = key_name(key);
        if stroke == "Esc" && (!state.pending.is_empty() || state.hydra.is_some()) {
            state.reset();
            return Resolution::Consumed;
        }
        if !state.pending.is_empty() {
            state.pending.push(stroke);
            let node = state
                .layer
                .as_deref()
                .and_then(|layer| self.node(layer))
                .and_then(|node| node.at(&state.pending));
            return match node {
                Some(node) => self.result(state, &ctx, node),
                None => {
                    state.reset();
                    Resolution::Cancelled("未知后续键，序列已取消".into())
                }
            };
        }
        let mut layers = vec![];
        if let Some(hydra) = &state.hydra {
            layers.push(format!("hydra:{hydra}"));
        }
        if let Some(transient) = &ctx.transient {
            self.inherited(transient, &mut layers);
        }
        layers.push(format!("buffer:{}", ctx.key));
        if let Some(rule) = self
            .config
            .buffers
            .iter()
            .find(|rule| rule.buffer == ctx.key)
        {
            for mode in &rule.minor_modes {
                self.inherited(mode, &mut layers);
            }
        }
        self.inherited(&self.mode(state, &ctx), &mut layers);
        layers.push("global".into());
        for layer in layers {
            if let Some(node) = self
                .node(&layer)
                .and_then(|node| node.children.get(&stroke))
                .filter(|node| node.enabled(&ctx))
            {
                if node.binding.as_ref().is_some_and(|binding| binding.unbind) {
                    continue;
                }
                state.pending.push(stroke.clone());
                state.pending_since = Some(Instant::now());
                state.layer = Some(layer);
                return self.result(state, &ctx, node);
            }
            if layer.starts_with("hydra:") {
                let replay = state
                    .hydra
                    .as_ref()
                    .and_then(|name| self.config.hydras.get(name))
                    .is_some_and(|hydra| hydra.unknown == "exit_and_reprocess");
                state.reset();
                return if replay {
                    self.resolve(state, ctx, key)
                } else {
                    Resolution::Cancelled("Hydra未绑定此键，已退出".into())
                };
            }
        }
        Resolution::Unbound
    }
    fn result(&self, state: &mut InputState, ctx: &Context, node: &Node) -> Resolution {
        let Some(binding) = &node.binding else {
            return Resolution::Pending(format!("{} …", state.pending.join(" ")));
        };
        if !binding.when.matches(ctx) {
            state.reset();
            return Resolution::Cancelled("绑定上下文条件已变化".into());
        }
        let in_hydra = state.hydra.is_some();
        state.pending.clear();
        state.pending_since = None;
        state.layer = None;
        let target = binding.target().expect("已编译绑定");
        if in_hydra && binding.after.as_deref() == Some("exit") {
            state.generation = state.generation.wrapping_add(1);
            state.hydra = None;
        }
        match &target {
            Target::Hydra(name) => {
                state.generation = state.generation.wrapping_add(1);
                state.hydra = Some(name.clone());
                state.entered = Some(Instant::now());
            }
            Target::Mode(mode) => {
                state.modes.insert((ctx.window, ctx.buffer), mode.clone());
                state.reset();
            }
            _ => {}
        }
        Resolution::Target(target)
    }
    pub fn hint(&self, state: &InputState) -> Option<String> {
        state
            .hydra
            .as_ref()
            .and_then(|name| self.config.hydras.get(name))
            .map(|hydra| {
                format!(
                    "{}：{} · Esc 退出",
                    hydra.title,
                    hydra
                        .heads
                        .iter()
                        .map(|head| format!("{} {}", head.keys.join(" "), head.hint))
                        .collect::<Vec<_>>()
                        .join(" · ")
                )
            })
    }
}
