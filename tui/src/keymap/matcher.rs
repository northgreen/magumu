//! 编译规则上的本地按键匹配，不调用动作实现或外部组件
//!
//! 规则树共享，半截序列/Hydra归窗口输入状态；上下文变化使无效序列退出。
//! 完整绑定不能同时作为前缀，避免靠延时猜测用户是执行还是继续输入
use super::{Binding, Config, Target, key_name};
use crossterm::event::KeyEvent;
use magumu_orchestration::{Error, Result};
use std::{collections::BTreeMap, time::Instant};
mod inspection;
pub use inspection::{BindingEntry, BindingStatus, Continuation};
#[derive(Clone, Debug, PartialEq, Eq)]
/// 本次按键的焦点与模式快照，只用于匹配，不构成业务授权凭据
pub struct Context {
    /// 当前内容是否接受编辑
    pub editable: bool,
    /// 是否关联业务agent
    pub has_agent: bool,
    /// 焦点Window数值身份
    pub window: u64,
    /// 当前Buffer数值身份
    pub buffer: u64,
    /// 当前Tab数值身份
    pub tab: u64,
    /// Buffer语义键，用于局部规则匹配
    pub key: String,
    /// 宿主默认主模式；可由视图内模式覆盖
    pub mode: String,
    /// 候选/面板等瞬态模式，优先于Buffer层
    pub transient: Option<String>,
    /// 当前是否受模态范围约束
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
                    return Err(Error::Configuration(
                        "完整绑定不能同时作为前缀".into(),
                    ));
                }
                node = node.children.entry(key.clone()).or_default();
            }
            if !node.children.is_empty() {
                return Err(Error::Configuration(
                    "前缀不能同时绑定完整动作".into(),
                ));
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
/// 已验证的本地Trie快照；匹配不创建Scope或查询组件目录
pub struct Keymaps {
    /// 编译时的定义快照；变更后须重新compile，不能直接修改后继续匹配
    pub config: Config,
    global: Node,
    modes: BTreeMap<String, Node>,
    buffers: BTreeMap<String, Node>,
    hydras: BTreeMap<String, Node>,
    sources: Vec<(String, Binding)>,
}
#[derive(Clone, Default)]
/// Desktop持有的可变输入状态；generation用于拒绝旧异步动作对新Hydra的清理
pub struct InputState {
    generation: u64,
    pending_since: Option<Instant>,
    /// 当前已输入但未完成的规范键序列
    pub pending: Vec<String>,
    /// 当前Hydra名
    pub hydra: Option<String>,
    /// 每个Window/Buffer视图的主模式覆盖
    pub modes: BTreeMap<(u64, u64), String>,
    context: Option<Context>,
    layer: Option<String>,
    entered: Option<Instant>,
}
#[derive(Clone, Debug, PartialEq)]
/// 一次按键匹配结果，不包含实际动作的执行结果
pub enum Resolution {
    /// 序列/上下文失效，附可展示原因
    Cancelled(String),
    /// 完整命中，交给宿主执行目标
    Target(Target),
    /// 合法前缀，附当前提示
    Pending(String),
    /// 已处理且不继续送入文本编辑
    Consumed,
    /// 未绑定，可按InputBehavior处理
    Unbound,
}
impl InputState {
    /// 当前输入代次；异步结果只能清理自己捕获的同代输入
    pub fn generation(&self) -> u64 {
        self.generation
    }
    /// 推进代次并清除前缀/Hydra/计时，保留视图主模式和上下文
    pub fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending.clear();
        self.pending_since = None;
        self.layer = None;
        self.hydra = None;
        self.entered = None;
    }
    /// 取消当前前缀或Hydra，语义与reset一致
    pub fn cancel(&mut self) {
        self.reset();
    }
}
impl Keymaps {
    /// 按模式继承优先级查询默认输入行为；无配置时Ignore
    pub fn input(&self, mode: &str) -> super::InputBehavior {
        let mut layers = vec![];
        self.inherited(mode, &mut layers);
        layers
            .iter()
            .filter_map(|layer| layer.strip_prefix("mode:"))
            .find_map(|name| {
                self.config.modes.get(name).and_then(|mode| mode.input)
            })
            .unwrap_or(super::InputBehavior::Ignore)
    }
    /// 只读解释绑定来源、遮蔽和前缀，不改变输入状态或执行动作
    pub fn describe(&self, state: &InputState, key: KeyEvent) -> Vec<String> {
        if !state.pending.is_empty() {
            let mut sequence = state.pending.clone();
            sequence.push(key_name(key));
            let layer = state.layer.as_deref().unwrap_or("");
            return vec![match self
                .node(layer)
                .and_then(|node| node.at(&sequence))
            {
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
        let layers = self.layers(state, ctx);
        let safety = self.config.global.iter().find(|binding| {
            binding.keys == [stroke.clone()]
                && binding.action.as_deref().is_some_and(|action| {
                    matches!(action, "ui.quit" | "ui.cancel")
                })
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
    /// 检查单调时钟上的毫秒超时；到期时reset并返回true
    pub fn expire(&self, state: &mut InputState) -> bool {
        let expired = state
            .hydra
            .as_ref()
            .and_then(|name| self.config.hydras.get(name))
            .and_then(|hydra| hydra.timeout_ms)
            .is_some_and(|timeout| {
                state.entered.is_some_and(|start| {
                    start.elapsed().as_millis() >= u128::from(timeout)
                })
            })
            || self.config.prefix_timeout_ms.is_some_and(|timeout| {
                state.pending_since.is_some_and(|start| {
                    start.elapsed().as_millis() >= u128::from(timeout)
                })
            });
        if expired {
            state.reset();
        }
        expired
    }
    /// 验证完整配置并编译各层Trie；完整绑定与前缀冲突返回Configuration
    pub fn compile(mut config: Config) -> Result<Self> {
        config.validate()?;
        let global = Node::compile(&config.global)?;
        let modes = config
            .modes
            .iter()
            .map(|(name, mode)| {
                Ok((name.clone(), Node::compile(&mode.bindings)?))
            })
            .collect::<Result<_>>()?;
        let buffers = config
            .buffers
            .iter()
            .map(|rule| {
                Ok((rule.buffer.clone(), Node::compile(&rule.bindings)?))
            })
            .collect::<Result<_>>()?;
        let hydras = config
            .hydras
            .iter()
            .map(|(name, hydra)| {
                Ok((name.clone(), Node::compile(&hydra.heads)?))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            config,
            global,
            modes,
            buffers,
            hydras,
            sources: vec![],
        })
    }
    /// 依次选择视图覆盖、Buffer默认和宿主默认主模式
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
    /// 焦点/绑定/Tab/模态变化时废弃旧前缀，并按Hydra作用域决定是否退出
    pub fn reconcile(&self, state: &mut InputState, ctx: Context) {
        if let Some(old) = &state.context {
            let changed = old.window != ctx.window
                || old.buffer != ctx.buffer
                || old.tab != ctx.tab
                || old.modal != ctx.modal
                || old.mode != ctx.mode
                || old.transient != ctx.transient;
            if changed {
                state.generation = state.generation.wrapping_add(1);
                state.pending.clear();
                state.pending_since = None;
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
    /// 按Hydra→瞬态→Buffer→附加模式→主模式→全局匹配，并更新输入状态
    ///
    /// 宿主须在此前处理同配置中的安全入口；本方法不调用外部动作或业务授权
    pub fn resolve(
        &self,
        state: &mut InputState,
        mut ctx: Context,
        key: KeyEvent,
    ) -> Resolution {
        ctx.mode = self.mode(state, &ctx);
        self.expire(state);
        self.reconcile(state, ctx.clone());
        let stroke = key_name(key);
        if stroke == "Esc"
            && (!state.pending.is_empty() || state.hydra.is_some())
        {
            state.reset();
            return Resolution::Consumed;
        }
        if !state.pending.is_empty() && stroke == "Backspace" {
            state.pending.pop();
            if state.pending.is_empty() {
                state.pending_since = None;
                state.layer = None;
            }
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
                Some(node) if node.enabled(&ctx) => {
                    self.result(state, &ctx, node)
                }
                Some(_) => {
                    state.reset();
                    Resolution::Cancelled("绑定上下文条件已变化".into())
                }
                None => {
                    state.reset();
                    Resolution::Cancelled("未知后续键，序列已取消".into())
                }
            };
        }
        let layers = self.layers(state, &ctx);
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
    fn result(
        &self,
        state: &mut InputState,
        ctx: &Context,
        node: &Node,
    ) -> Resolution {
        let Some(binding) = &node.binding else {
            return Resolution::Pending(format!(
                "{} …",
                state.pending.join(" ")
            ));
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
    /// 生成当前Hydra头部提示；没有有效Hydra时返回None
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
                        .map(|head| format!(
                            "{} {}",
                            head.keys.join(" "),
                            head.hint
                        ))
                        .collect::<Vec<_>>()
                        .join(" · ")
                )
            })
    }
}
