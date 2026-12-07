//! 面向组件边界的脱敏错误，绝不携带被校验的原始实例。
use composition_compat::ComponentValue;
use std::fmt;

/// 配置失败分类；静态Schema错误与实际配置值错误分开。
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "configuration.error_kind", version = 1)]
pub enum ErrorKind {
    /// 定义名称为空、过长或包含不允许的字符。
    InvalidIdentity,
    /// Schema结构、引用或限制无效。
    InvalidSchema,
    /// 用户可写字段缺少说明。
    MissingDescription,
    /// 声明的默认值或示例不满足约束。
    InvalidExample,
    /// 配置值不满足Schema。
    InvalidValue,
    /// 字段或定义已有其他所有者。
    Conflict,
    /// 读取范围、代次或授予已失效。
    AccessDenied,
    /// 更新基于过期配置版本。
    RevisionConflict,
}
/// 脱敏错误；pointer是实例或声明内的JSON Pointer，constraint用于定位约束。
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue)]
#[component_value(name = "configuration.error", version = 1)]
pub struct Error {
    /// 可按类型处理的失败原因。
    pub kind: ErrorKind,
    /// 组件发布的定义身份，不含配置值。
    pub definition: String,
    /// 指向配置实例或Schema节点的JSON Pointer。
    pub pointer: String,
    /// 指向约束的Schema路径，或注册检查的固定原因标签。
    pub constraint: String,
}
impl Error {
    pub(crate) fn at(
        kind: ErrorKind,
        id: &str,
        pointer: &str,
        constraint: &str,
    ) -> Self {
        Self {
            kind,
            definition: id.into(),
            pointer: pointer.into(),
            constraint: constraint.into(),
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "配置{:?} [{}] {} ({})",
            self.kind, self.definition, self.pointer, self.constraint
        )
    }
}
impl std::error::Error for Error {}
/// 配置检查和注册操作的结果。
pub type Result<T> = std::result::Result<T, Error>;
