//! 严格无版本键位定义与覆盖规则；合并后统一验证并编译发布
use super::{key_name, parse_key};
use magumu_orchestration::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.keymap.config", version = 3)]
/// 用户文件及注册贡献的键位定义；协议DTO版本与文件version不是同一字段
#[derive(schemars::JsonSchema)]
pub struct Config {
    /// 内部DTO标记；用户文件按当前声明解析。
    #[serde(skip, default = "one")]
    #[schemars(skip)]
    pub version: u32,
    /// 半截序列超时毫秒数；None不自动超时，Some(0)无效
    #[serde(default)]
    pub prefix_timeout_ms: Option<u64>,
    /// 连续运行级 Esc 升级窗口，毫秒；省略为 800，范围 1..10000。
    #[serde(default)]
    #[schemars(range(min = 1, max = 10000))]
    pub stop_escalation_ms: Option<u64>,
    /// 窗口滚动偏好；省略采用默认平滑滚动，低运动优先。
    #[serde(default)]
    pub scroll: Option<crate::configuration::ScrollSettings>,
    /// 延迟显示下一键的小面板；省略使用开启、400ms、48列12行。
    #[serde(default)]
    pub which_key: Option<super::WhichKeySettings>,
    /// 全局最低优先级绑定；退出/取消安全入口由宿主先行处理
    #[serde(default)]
    pub global: Vec<Binding>,
    /// 具名模式及其继承关系
    #[serde(default)]
    pub modes: BTreeMap<String, Mode>,
    /// 按Buffer语义键匹配的局部规则
    #[serde(default)]
    pub buffers: Vec<BufferRule>,
    /// 临时重复操作模式
    #[serde(default)]
    pub hydras: BTreeMap<String, Hydra>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            prefix_timeout_ms: None,
            stop_escalation_ms: None,
            scroll: None,
            which_key: None,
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
/// 模式定义；继承按声明顺序查找，当前模式优先于父模式
#[derive(schemars::JsonSchema)]
pub struct Mode {
    /// 未匹配键的处理；None沿继承链查找
    pub input: Option<InputBehavior>,
    /// 父模式名，校验拒绝未知引用、环和过深继承。
    /// 将默认edit的extends设为["vim"]显式启用Vim常用子集；省略保持普通编辑。
    pub extends: Vec<String>,
    /// 当前模式的显式绑定
    pub bindings: Vec<Binding>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.keymap.input_behavior", version = 2)]
/// 未绑定普通键的宿主处理方式
#[derive(schemars::JsonSchema)]
pub enum InputBehavior {
    /// 送入当前可编辑内容
    Text,
    /// 忽略，不修改隐藏草稿
    Ignore,
    /// 送入命令面板的独立筛选文本
    Palette,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.keymap.buffer_rule", version = 2)]
/// 一个Buffer语义键的局部规则；不使用临时数值BufferId匹配
#[derive(schemars::JsonSchema)]
pub struct BufferRule {
    /// 主模式前参与匹配的附加模式
    #[serde(default)]
    pub minor_modes: Vec<String>,
    /// 宿主提供的Buffer语义键
    pub buffer: String,
    /// 默认主模式；None使用宿主上下文
    #[serde(default)]
    pub mode: Option<String>,
    /// 优先于附加/主模式的局部绑定
    #[serde(default)]
    pub bindings: Vec<Binding>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.keymap.hydra", version = 2)]
/// 有作用域和退出策略的临时键层
#[derive(schemars::JsonSchema)]
pub struct Hydra {
    /// 状态栏提示标题
    pub title: String,
    /// buffer_view、tab或desktop，决定焦点变更后的保留范围
    pub scope: String,
    /// 临时层内的绑定
    #[serde(default)]
    pub heads: Vec<Binding>,
    /// 未知键策略：exit_consume或exit_and_reprocess
    #[serde(default = "consume")]
    pub unknown: String,
    /// 进入后超时毫秒数；None不超时
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}
fn consume() -> String {
    "exit_consume".into()
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
/// 一条有限键序列，目标恰为action/hydra/mode/consume/unbind之一
#[derive(schemars::JsonSchema)]
pub struct Binding {
    /// 所有已指定条件必须同时满足
    pub when: When,
    /// 目录填入的来源标签，不从用户JSON读取
    #[serde(skip)]
    pub origin: String,
    /// 动作公开版本，必须非零
    #[serde(default = "one")]
    pub version: u32,
    /// 1至8个按键名称，normalize后使用规范拼写
    pub keys: Vec<String>,
    /// 动作身份，不得自行包含@版本后缀
    pub action: Option<String>,
    /// 无能力JSON动作参数，最多64KiB
    pub args: serde_json::Value,
    /// 要进入的Hydra名
    pub hydra: Option<String>,
    /// 要切换的主模式名，状态归Window/Buffer视图
    pub mode: Option<String>,
    /// 消费按键但不执行动作
    pub consume: bool,
    /// 撤销本层绑定并继续查找低优先级层
    pub unbind: bool,
    /// 提示文本，最多256字节
    pub hint: String,
    /// Hydra动作后的stay或exit；None保留当前Hydra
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
/// 可选上下文条件；None不限制该维度，不构成业务权限
#[derive(schemars::JsonSchema)]
pub struct When {
    /// 是否为可编辑Buffer
    pub editable: Option<bool>,
    /// 是否位于模态范围
    pub modal: Option<bool>,
    /// 当前视图是否关联agent
    pub agent: Option<bool>,
    /// 当前主模式名称
    pub mode: Option<String>,
}
impl When {
    /// 只读匹配全部显式条件，不请求目录或运行时
    pub fn matches(&self, context: &super::Context) -> bool {
        self.editable.is_none_or(|value| value == context.editable)
            && self.modal.is_none_or(|value| value == context.modal)
            && self.agent.is_none_or(|value| value == context.has_agent)
            && self.mode.as_ref().is_none_or(|mode| mode == &context.mode)
    }
}
#[derive(Clone, Debug, PartialEq)]
/// 已解析的唯一绑定目标；匹配器返回数据，实际执行由宿主派发
pub enum Target {
    /// 版本化动作名称与参数
    Action(String, serde_json::Value),
    /// 进入临时层
    Hydra(String),
    /// 修改当前视图主模式
    Mode(String),
    /// 消费输入
    Consume,
    /// 跳过本层
    Unbind,
}
impl Binding {
    /// 构造内置来源的版本1动作绑定；仍须统一normalize和编译
    pub fn action(keys: &[&str], action: &str) -> Self {
        Self {
            origin: "builtin".into(),
            keys: keys.iter().map(|key| (*key).into()).collect(),
            action: Some(action.into()),
            ..Self::default()
        }
    }
    /// 解析唯一目标，版本大于1时附加@后缀；目标数量不为1返回Configuration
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
    /// 就地规范键名并检查长度、版本、参数和目标；失败返回Configuration
    ///
    /// 失败前可能已规范部分键名，因此调用者应在候选配置上执行再原子发布
    pub fn normalize(&mut self) -> Result<()> {
        if self.keys.iter().any(|key| key.len() > 128)
            || self.hint.len() > 256
            || crate::components::data_tree::size(&self.args) > 65_536
        {
            return Err(Error::Configuration(
                "绑定键名/提示/参数超过限制".into(),
            ));
        }
        if self.version == 0
            || self
                .action
                .as_ref()
                .is_some_and(|action| action.contains('@'))
        {
            return Err(Error::Configuration(
                "动作版本须大于0，身份不能含@".into(),
            ));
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
    /// 规范单个来源并拒绝同列表重复键；跨来源覆盖留给overlay
    pub fn normalize_contribution(&mut self) -> Result<()> {
        if self
            .stop_escalation_ms
            .is_some_and(|ms| ms == 0 || ms > 10000)
        {
            return Err(Error::Configuration(
                "stop_escalation_ms 必须在 1..10000 毫秒范围内".into(),
            ));
        }
        let lists = std::iter::once(&mut self.global)
            .chain(self.modes.values_mut().map(|mode| &mut mode.bindings))
            .chain(self.buffers.iter_mut().map(|rule| &mut rule.bindings))
            .chain(self.hydras.values_mut().map(|hydra| &mut hydra.heads));
        for list in lists {
            let mut seen = BTreeSet::new();
            for binding in list {
                binding.normalize()?;
                if !seen.insert(binding.keys.clone()) {
                    return Err(Error::Configuration(
                        "同一来源重复键序列".into(),
                    ));
                }
            }
        }
        Ok(())
    }
    /// 为尚无来源的绑定填写标签，保留已有来源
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
    /// 规范并校验合并后的规模、版本、引用及安全入口条件
    ///
    /// 非法定义返回Configuration；完整绑定/前缀冲突还须由Keymaps::compile检查
    pub fn validate(&mut self) -> Result<()> {
        if let Some(settings) = self.which_key {
            settings.validate()?;
        }
        if self.global.iter().any(|binding| {
            binding
                .action
                .as_deref()
                .is_some_and(|action| matches!(action, "ui.quit" | "ui.cancel"))
                && binding.when != When::default()
        }) {
            return Err(Error::Configuration(
                "安全入口不能附加上下文条件".into(),
            ));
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
            return Err(Error::Configuration(
                "Keymap规模或前缀超时超限".into(),
            ));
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
            if !matches!(
                hydra.scope.as_str(),
                "buffer_view" | "tab" | "desktop"
            ) || !matches!(
                hydra.unknown.as_str(),
                "exit_consume" | "exit_and_reprocess"
            ) || hydra.timeout_ms == Some(0)
            {
                return Err(Error::Configuration(
                    "无效Hydra作用域/退出策略/超时".into(),
                ));
            }
            lists.push(&mut hydra.heads);
        }
        for list in lists {
            if list.len() > 512 {
                return Err(Error::Configuration(
                    "单个Keymap最多512条绑定".into(),
                ));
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
                    return Err(Error::Configuration(format!(
                        "未知Hydra：{name}"
                    )));
                }
                Target::Mode(name) if !self.modes.contains_key(&name) => {
                    return Err(Error::Configuration(format!(
                        "未知Mode：{name}"
                    )));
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
                return Err(Error::Configuration(
                    "Buffer默认Mode不存在".into(),
                ));
            }
        }
        Ok(())
    }
    fn visit(
        &self,
        name: &str,
        path: &mut BTreeSet<String>,
        depth: usize,
    ) -> Result<()> {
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
    /// 按规范键序列覆盖同名规则，Hydra整体替换；不在此验证最终定义
    pub fn overlay(&mut self, other: Config) {
        if other.stop_escalation_ms.is_some() {
            self.stop_escalation_ms = other.stop_escalation_ms;
        }
        if other.which_key.is_some() {
            self.which_key = other.which_key;
        }
        if other.scroll.is_some() {
            self.scroll = other.scroll;
        }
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
