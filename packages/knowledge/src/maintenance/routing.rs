//! 逐任务模型选择只描述调用策略，费用与来源授权仍由维护器持有。
use super::*;

/// 一项任务的模型及有限回退链；缺省模型由可信宿主传入。
#[derive(
    Clone,
    Debug,
    Default,
    Serialize,
    Deserialize,
    ComponentValue,
    schemars::JsonSchema,
)]
#[serde(default, deny_unknown_fields)]
#[component_value(name = "knowledge.task_model", version = 1)]
pub struct TaskModel {
    /// 显式provider/model别名；None继承该任务的宿主默认模型。
    pub model: Option<String>,
    /// 首次生成失败后的至多四个候选；空数组禁用回退，None继承默认链。
    #[schemars(length(max = 4))]
    pub fallback: Option<Vec<String>>,
    /// 供应商推理强度；None使用所选模型配置。
    pub thinking: Option<Thinking>,
}

/// 统一的有界推理策略，由 Adapter 映射至供应商字段。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ComponentValue,
    schemars::JsonSchema,
    composition_compat::PortableValue,
)]
#[serde(rename_all = "snake_case")]
#[component_value(name = "knowledge.thinking", version = 1)]
pub enum Thinking {
    /// 请求关闭可选推理。
    Off,
    /// 最低推理预算。
    Minimal,
    /// 低预算。
    Low,
    /// 中等预算。
    Medium,
    /// 高预算。
    High,
}
impl Thinking {
    /// 供应商参数的固定值；绝不接受任意原文或凭据。
    pub fn effort(&self) -> &'static str {
        match self {
            Self::Off => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}
impl TaskModel {
    /// 保留显式顺序并拒绝空身份、重复候选及过长回退链。
    pub fn candidates(&self, inherited: &str) -> Result<Vec<String>> {
        let primary = self.model.as_deref().unwrap_or(inherited).to_owned();
        let mut candidates = vec![primary];
        candidates.extend(self.fallback.clone().unwrap_or_default());
        let mut unique = std::collections::BTreeSet::new();
        if candidates.len() > 5
            || candidates.iter().any(|name| {
                name.trim().is_empty()
                    || name.trim() != name
                    || name.chars().any(char::is_control)
                    || !unique.insert(name)
            })
        {
            return Err(Error::Invalid("任务模型身份或fallback链无效".into()));
        }
        Ok(candidates)
    }
}

/// Dreamer为后台维护的默认路由，各项覆盖独立；免费checker没有模型路由。
#[derive(
    Clone,
    Debug,
    Default,
    Serialize,
    Deserialize,
    ComponentValue,
    schemars::JsonSchema,
)]
#[serde(default, deny_unknown_fields)]
#[component_value(name = "knowledge.task_models", version = 1)]
pub struct TaskModels {
    /// 后台默认模型与推理策略；总费用开关仍为maintenance.enabled。
    pub dreamer: TaskModel,
    /// 核实事实。
    pub verify: TaskModel,
    /// 去重。
    pub deduplicate: TaskModel,
    /// 提炼primer。
    pub extract_primer: TaskModel,
    /// 分层历史摘要。
    pub historian: TaskModel,
}
impl TaskModels {
    /// 仅在字段缺省时继承Dreamer，不根据前台small模型推测选择。
    pub fn route(&self, kind: &JobKind) -> TaskModel {
        let mut route = match kind {
            JobKind::Verify => self.verify.clone(),
            JobKind::Deduplicate => self.deduplicate.clone(),
            JobKind::ExtractPrimer => self.extract_primer.clone(),
            JobKind::Historian => self.historian.clone(),
            JobKind::EvaluateNotes => return TaskModel::default(),
        };
        route.model = route.model.or_else(|| self.dreamer.model.clone());
        if route.thinking.is_none() {
            route.thinking = self.dreamer.thinking.clone();
        }
        if route.fallback.is_none() {
            route.fallback = self.dreamer.fallback.clone();
        }
        route
    }
}
