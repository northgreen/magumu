//! Slash 参数的最小语法：只保留原始文本，变量展开与引号解码由后续阶段处理
//!
//! 所有坐标均为原始文本的UTF-8字节偏移。补全容忍未闭合引号；执行拒绝
//! 未闭合的普通参数。反斜杠只在双引号内转义双引号和反斜杠，普通Windows
//! 路径中的反斜杠原样保存。
mod lexer;
mod parser;
/// 当前 Agent 的显式任务预算与原样正文命令。
pub mod task;
mod text_edit;
pub use lexer::{Quote, Token, tokenize};
pub use parser::{Argument, ParameterContext, ParsedCommand};
use serde::{Deserialize, Serialize};
pub use text_edit::{TextEdit, quote_value};

/// 有界命令声明；各分支按声明顺序匹配，不执行shell语法
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.command.syntax", version = 1)]
pub struct CommandSyntax {
    /// 显式分支；空集合表示无参数
    pub routes: Vec<Route>,
}
/// 一条参数序列和在指定位置允许的选项
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.command.route", version = 1)]
pub struct Route {
    /// 有序位置参数；可选参数只能出现在末尾
    pub arguments: Vec<ArgumentSpec>,
    /// 选项；无值选项的value为None
    pub options: Vec<OptionSpec>,
    /// 选项允许出现的位置
    pub placement: OptionPlacement,
}
/// 选项的位置限制，保留approve前缀和yolo后缀语义
#[derive(
    Clone,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.command.option_placement", version = 1)]
pub enum OptionPlacement {
    /// 仅位置参数之前
    Prefix,
    /// 仅位置参数之后
    Suffix,
    /// 任意普通参数之间，不进入RawTail
    #[default]
    Anywhere,
}
/// 普通参数、子命令或原始尾部
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.command.argument_spec", version = 1)]
pub struct ArgumentSpec {
    /// 分支内唯一身份，也用于用法展示
    pub id: String,
    /// 参数的值域及候选源
    pub kind: ArgumentKind,
    /// 是否允许省略
    pub optional: bool,
}
/// 选项的基数、互斥和可选值声明
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.command.option_spec", version = 1)]
pub struct OptionSpec {
    /// 完整的--名称
    pub name: String,
    /// Some表示需要一个值，None表示无值开关
    pub value: Option<ArgumentSpec>,
    /// 相同选项能否重复
    pub repeatable: bool,
    /// 同一非空组内的选项互斥
    pub exclusive_group: Option<String>,
}
/// 候选源身份，不包含执行或文件系统能力
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.command.entity", version = 1)]
pub enum Entity {
    /// 已注册模型的公开别名
    Model,
    /// 角色名称
    Role,
    /// Agent身份
    Agent,
    /// 任务身份，执行时仍复核状态
    Task,
    /// 待处理交互身份
    Interaction,
    /// 批准交互的allow/deny；普通问答没有候选
    InteractionAnswer,
    /// 当前授权范围内的规则身份
    ApprovalRule,
    /// 当前角色可用工具名
    Tool,
    /// Window身份
    Window,
    /// Buffer身份
    Buffer,
    /// 主题提供者公开主题名
    Theme,
    /// 高亮组名
    HighlightGroup,
    /// Manager管理的组件名称
    Component,
    /// 提供者自有只读候选，不授予宿主其他目录
    Custom(String),
}
/// 路径基准由宿主按命令原有语义授权
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.command.path_base", version = 1)]
pub enum PathBase {
    /// 进程工作目录
    Cwd,
    /// 目标agent的工作区
    AgentWorkspace,
    /// 配置所属目录，不能从普通扩展任意指定绝对路径
    Configuration,
}
/// 最小参数值域；RawTail只在序列末尾，内容不参与通用补全
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.command.argument_kind", version = 1)]
pub enum ArgumentKind {
    /// 固定子命令或分隔符
    Literal(String),
    /// 有限枚举
    Enum(Vec<String>),
    /// 闭区间无符号整数
    Integer {
        /// 含端点的最小值
        min: u64,
        /// 含端点的最大值
        max: u64,
    },
    /// 无静态候选的普通文字
    Text,
    /// 正式只读目录
    Entity(Entity),
    /// 只读取目录元数据，不读文件正文
    Path {
        /// 路径解释基准
        base: PathBase,
        /// 仅目录
        directories: bool,
        /// 可选文件扩展名（不含点）
        extensions: Vec<String>,
    },
    /// 保留原始字节；是否允许显式@附件候选
    RawTail {
        /// 显式@附件候选是否允许
        attachments: bool,
    },
    /// 正文原样保留，只允许在首个token提供此只读源的候选
    RawSuggestions {
        /// 候选依据前置参数确定；不能通用补选项或路径
        source: Entity,
    },
}
impl ArgumentKind {
    pub(crate) fn raw(&self) -> bool {
        matches!(self, Self::RawTail { .. } | Self::RawSuggestions { .. })
    }
}
impl ArgumentSpec {
    /// 创建必填参数
    pub fn required(id: impl Into<String>, kind: ArgumentKind) -> Self {
        Self {
            id: id.into(),
            kind,
            optional: false,
        }
    }
    /// 将参数标记为可省略
    pub fn optional(mut self) -> Self {
        self.optional = true;
        self
    }
}
impl CommandSyntax {
    /// 声明一条无选项的位置参数分支
    pub fn sequence(arguments: Vec<ArgumentSpec>) -> Self {
        Self {
            routes: vec![Route {
                arguments,
                ..Route::default()
            }],
        }
    }
    /// 验证声明的预算、唯一身份、选项和RawTail边界
    pub fn validate(&self) -> Result<(), String> {
        if self.routes.len() > 32 {
            return Err("语法最多32分支".into());
        }
        for route in &self.routes {
            route.validate()?;
        }
        Ok(())
    }
    /// 从同一声明生成用法，不解析人类usage字符串
    pub fn usage(&self) -> String {
        self.routes
            .iter()
            .map(Route::usage)
            .collect::<Vec<_>>()
            .join(" | ")
    }
}
impl Route {
    fn validate(&self) -> Result<(), String> {
        use std::collections::BTreeSet;
        if self.arguments.len() > 32 || self.options.len() > 32 {
            return Err("每分支最多32参数/选项".into());
        }
        let mut ids = BTreeSet::new();
        let mut optional = false;
        for (index, arg) in self.arguments.iter().enumerate() {
            validate_argument(arg)?;
            if !ids.insert(&arg.id) || (optional && !arg.optional) {
                return Err("参数身份重复或可选参数后存在必填参数".into());
            }
            optional |= arg.optional;
            if arg.kind.raw() && index + 1 != self.arguments.len() {
                return Err("RawTail必须为末尾参数".into());
            }
        }
        let mut names = BTreeSet::new();
        for option in &self.options {
            if !option.name.starts_with("--")
                || option.name.len() > 64
                || option.name.len() <= 2
                || !safe_word(&option.name)
                || !names.insert(&option.name)
            {
                return Err("选项名称无效或重复".into());
            }
            if let Some(value) = &option.value {
                validate_argument(value)?;
                if value.optional || value.kind.raw() {
                    return Err("选项值必须为必填普通参数".into());
                }
            }
        }
        Ok(())
    }
    fn usage(&self) -> String {
        let args = self
            .arguments
            .iter()
            .map(argument_usage)
            .collect::<Vec<_>>()
            .join(" ");
        let options = self
            .options
            .iter()
            .map(|option| {
                let value = option
                    .value
                    .as_ref()
                    .map(argument_usage)
                    .map(|value| format!(" {value}"))
                    .unwrap_or_default();
                format!("[{}{value}]", option.name)
            })
            .collect::<Vec<_>>()
            .join(" ");
        let parts = if self.placement == OptionPlacement::Prefix {
            [options, args]
        } else {
            [args, options]
        };
        parts
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }
}
fn argument_usage(arg: &ArgumentSpec) -> String {
    let text = match &arg.kind {
        ArgumentKind::Literal(value) => value.clone(),
        ArgumentKind::Enum(values) => values.join("|"),
        _ => arg.id.clone(),
    };
    if arg.optional {
        format!("[{text}]")
    } else {
        text
    }
}
fn safe_word(value: &str) -> bool {
    !value.is_empty()
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
}
fn validate_argument(arg: &ArgumentSpec) -> Result<(), String> {
    if arg.id.len() > 64 || !safe_word(&arg.id) {
        return Err("参数身份无效".into());
    }
    match &arg.kind {
        ArgumentKind::Literal(value)
            if value.len() > 256 || !safe_word(value) =>
        {
            Err("字面量无效".into())
        }
        ArgumentKind::Enum(values)
            if values.is_empty()
                || values.len() > 128
                || values.iter().any(|v| v.len() > 256 || !safe_word(v)) =>
        {
            Err("枚举无效或超限".into())
        }
        ArgumentKind::Integer { min, max } if min > max => {
            Err("整数范围倒置".into())
        }
        _ => Ok(()),
    }
}
