//! 已编译规则无运行期正则构造；每个范围独立求拒绝优先结论。
use super::*;
use crate::{Error, Result};
use regex::{Regex, RegexBuilder};
use serde_json::Value;
use std::path::Path;

/// 命中来源，供审计和显式拒绝使用。
#[derive(Clone, Debug)]
pub struct RuleMatch {
    /// 规则身份。
    pub id: String,
    /// 该范围内明确拒绝优先。
    pub denied: bool,
}
/// 完整检查的政策结果，Ask留给人工交互或YOLO。
#[derive(Clone, Debug)]
pub enum Decision {
    /// 允许来源。
    Allow {
        /// 最高有效范围的固定来源标签。
        source: String,
        /// 命中规则；类别默认允许时为空。
        rule: Option<String>,
    },
    /// 拒绝详情。
    Deny(PermissionDenied),
    /// 需要人工确认。
    Ask,
}
struct CompiledField {
    field: Field,
    regex: Option<Regex>,
}
struct CompiledRule {
    rule: Rule,
    fields: Vec<CompiledField>,
}
/// 有界、预编译的单范围规则集合。
#[derive(Default)]
pub struct CompiledRules(Vec<CompiledRule>);
fn invalid(message: &str) -> Error {
    Error::Configuration(format!("权限策略：{message}"))
}
fn scalar_valid(value: &Scalar) -> bool {
    match value {
        Scalar::String(value) => value.len() <= 8192,
        Scalar::Number(value) => {
            value.is_finite() && value.abs() < 9_007_199_254_740_992.0
        }
        _ => true,
    }
}
impl CompiledRules {
    /// 校验同范围ID、工具名、字段界限并一次性编译正则。
    pub fn compile(rules: &[Rule]) -> Result<Self> {
        if rules.len() > 128 {
            return Err(invalid("每个范围最多128条规则"));
        }
        let mut ids = std::collections::BTreeSet::new();
        let mut field_count = 0;
        let mut regex_count = 0;
        let mut output = Vec::with_capacity(rules.len());
        for rule in rules {
            if let Some(Condition::All(fields) | Condition::Any(fields)) =
                &rule.condition
            {
                field_count += fields.len();
                regex_count += fields
                    .iter()
                    .filter(|f| matches!(f.test, FieldTest::Regex(_)))
                    .count();
            }
            if field_count > 256 || regex_count > 16 {
                return Err(invalid("每范围最多256字段、16个正则"));
            }
            if rule.id.is_empty()
                || rule.id.len() > 128
                || !ids.insert(&rule.id)
                || !rule.id.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || b"._-".contains(&byte)
                })
            {
                return Err(invalid("规则ID为空、过长或重复"));
            }
            crate::approval::compile_rule(&rule.tool, ".*")?;
            output.push(CompiledRule::compile(rule)?);
        }
        Ok(Self(output))
    }
    /// 匹配单个范围；未命中的条件继续，拒绝优先于本范围允许。
    pub fn matches(
        &self,
        tool: &str,
        input: &Value,
        root: &Path,
    ) -> Result<Option<RuleMatch>> {
        let mut allowed = None;
        for rule in &self.0 {
            if rule.rule.tool != tool || !rule.matches(input, root)? {
                continue;
            }
            let denied = matches!(
                rule.rule.effect,
                Effect::Deny | Effect::ConditionalDeny
            );
            let matched = RuleMatch {
                id: rule.rule.id.clone(),
                denied,
            };
            if denied {
                return Ok(Some(matched));
            }
            allowed.get_or_insert(matched);
        }
        Ok(allowed)
    }
}
impl CompiledRule {
    fn compile(rule: &Rule) -> Result<Self> {
        let conditional = matches!(
            rule.effect,
            Effect::ConditionalAllow | Effect::ConditionalDeny
        );
        if conditional != rule.condition.is_some() {
            return Err(invalid(
                "条件策略须携带condition，直接策略须省略condition",
            ));
        }
        let fields = match &rule.condition {
            Some(Condition::All(fields) | Condition::Any(fields)) => {
                fields.as_slice()
            }
            None => &[],
        };
        if conditional && (fields.is_empty() || fields.len() > 64) {
            return Err(invalid("条件组须包含1至64字段"));
        }
        Ok(Self {
            rule: rule.clone(),
            fields: fields
                .iter()
                .map(|field| compile_tool_field(&rule.tool, field))
                .collect::<Result<_>>()?,
        })
    }
    fn matches(&self, input: &Value, root: &Path) -> Result<bool> {
        let mut values = Vec::with_capacity(self.fields.len());
        // 全部规范化均检查边界，避免any短路掩盖非法路径。
        for field in &self.fields {
            values.push(field.matches(input, root)?);
        }
        Ok(match self.rule.condition {
            Some(Condition::Any(_)) => values.into_iter().any(|v| v),
            _ => values.into_iter().all(|v| v),
        })
    }
}
fn compile_tool_field(tool: &str, field: &Field) -> Result<CompiledField> {
    let mut field = field.clone();
    if tool.starts_with("fs.") && field.path == ["arguments", "path"] {
        field.normalize_path = true;
    }
    CompiledField::compile(&field)
}
impl CompiledField {
    fn compile(field: &Field) -> Result<Self> {
        if field.path.is_empty()
            || field.path.len() > 16
            || field.path.iter().any(|p| p.is_empty() || p.len() > 128)
            || !matches!(
                field.path[0].as_str(),
                "arguments"
                    | "tool"
                    | "workspace"
                    | "agent"
                    | "run"
                    | "task"
                    | "generation"
                    | "permission"
            )
        {
            return Err(invalid("非法字段路径"));
        }
        let regex = match &field.test {
            FieldTest::Regex(pattern) => Some(compile_regex(pattern)?),
            FieldTest::Eq(value) if !scalar_valid(value) => {
                return Err(invalid("非法标量"));
            }
            FieldTest::Enum(values)
                if values.is_empty()
                    || values.len() > 64
                    || values.iter().any(|v| !scalar_valid(v)) =>
            {
                return Err(invalid("非法枚举"));
            }
            _ => None,
        };
        Ok(Self {
            field: field.clone(),
            regex,
        })
    }
    fn matches(&self, input: &Value, root: &Path) -> Result<bool> {
        let value = match lookup(input, &self.field.path) {
            Lookup::Present(value) => Some(value),
            Lookup::Missing => None,
            Lookup::WrongType => return Ok(false),
        };
        let normalized = if self.field.normalize_path {
            value
                .and_then(Value::as_str)
                .map(|path| {
                    crate::workspace::resolve(root, path, true).and_then(
                        |path| {
                            path.to_str()
                                .map(|path| Value::String(path.into()))
                                .ok_or_else(|| {
                                    invalid("规范路径无法表示为UTF-8")
                                })
                        },
                    )
                })
                .transpose()?
        } else {
            None
        };
        let value = normalized.as_ref().or(value);
        Ok(match &self.field.test {
            FieldTest::Missing => value.is_none(),
            FieldTest::Null => value.is_some_and(Value::is_null),
            FieldTest::Eq(expected) => {
                value.is_some_and(|v| equal(v, expected))
            }
            FieldTest::Enum(values) => {
                value.is_some_and(|v| values.iter().any(|s| equal(v, s)))
            }
            FieldTest::Regex(_) => {
                let Some(input) = value.and_then(Value::as_str) else {
                    return Ok(false);
                };
                // 超预算使整次准入失败，不能退回外层规则或YOLO。
                if input.len() > 8192 {
                    return Err(Error::InvalidArguments(
                        "权限正则字段字符串超过8192字节预算".into(),
                    ));
                }
                self.regex.as_ref().unwrap().is_match(input)
            }
        })
    }
}
enum Lookup<'a> {
    Present(&'a Value),
    Missing,
    WrongType,
}
fn lookup<'a>(input: &'a Value, path: &[String]) -> Lookup<'a> {
    let mut current = input;
    for segment in path {
        let next = match current {
            Value::Object(map) => map.get(segment),
            Value::Array(array) => {
                let Ok(index) = segment.parse::<usize>() else {
                    return Lookup::WrongType;
                };
                array.get(index)
            }
            _ => return Lookup::WrongType,
        };
        let Some(next) = next else {
            return Lookup::Missing;
        };
        current = next;
    }
    Lookup::Present(current)
}
fn equal(actual: &Value, expected: &Scalar) -> bool {
    match expected {
        Scalar::Null => actual.is_null(),
        Scalar::Boolean(v) => actual.as_bool() == Some(*v),
        Scalar::Integer(v) => actual.as_i64() == Some(*v),
        Scalar::Unsigned(v) => actual.as_u64() == Some(*v),
        Scalar::Number(v) => actual.as_f64().is_some_and(|actual| {
            actual.abs() < 9_007_199_254_740_992.0 && actual == *v
        }),
        Scalar::String(v) => actual.as_str() == Some(v.as_str()),
    }
}
fn compile_regex(pattern: &str) -> Result<Regex> {
    if pattern.is_empty() || pattern.len() > 4096 {
        return Err(invalid("正则须为1至4096字节"));
    }
    RegexBuilder::new(pattern)
        .size_limit(1_048_576)
        .dfa_size_limit(1_048_576)
        .build()
        .map_err(|_| invalid("无效或过于复杂的正则"))
}
