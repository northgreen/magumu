//! 依赖目标与本次激活所需的存在性。
use crate::{ComponentValue, Result, Shape, Value};
use std::collections::BTreeMap;

/// 提供者在激活时是否必须存在。
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    ComponentValue,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[component_value(name = "composition.presence", version = 1)]
pub enum Presence {
    /// 缺席时等待提供者。
    Required,
    /// 缺席时将本代次绑定冻结为 None。
    Optional,
}

/// 具有明确存在性声明的依赖目标。
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct Requirement<T> {
    /// 完整目标身份或契约。
    pub target: T,
    /// 本代次对目标存在性的要求。
    pub presence: Presence,
}
impl<T> Requirement<T> {
    /// 声明必需目标。
    pub fn required(target: T) -> Self {
        Self {
            target,
            presence: Presence::Required,
        }
    }
    /// 声明可选目标。
    pub fn optional(target: T) -> Self {
        Self {
            target,
            presence: Presence::Optional,
        }
    }
    /// 转换目标并保留存在性。
    pub fn map<U>(self, map: impl FnOnce(T) -> U) -> Requirement<U> {
        Requirement {
            target: map(self.target),
            presence: self.presence,
        }
    }
}
impl<T> From<T> for Requirement<T> {
    fn from(target: T) -> Self {
        Self::required(target)
    }
}
impl From<&str> for Requirement<String> {
    fn from(target: &str) -> Self {
        Self::required(target.into())
    }
}
macro_rules! requirement_value {
    ($target:ty, $dto:ident, $name:literal) => {
        #[derive(ComponentValue)]
        #[component_value(name = $name, version = 1)]
        struct $dto {
            target: $target,
            presence: Presence,
        }
        impl ComponentValue for Requirement<$target> {
            fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
                $dto::shape(types)
            }
            fn into_value(self) -> Result<Value> {
                $dto {
                    target: self.target,
                    presence: self.presence,
                }
                .into_value()
            }
            fn from_value(value: Value) -> Result<Self> {
                let dto = $dto::from_value(value)?;
                Ok(Self {
                    target: dto.target,
                    presence: dto.presence,
                })
            }
        }
    };
}
requirement_value!(String, NameRequirement, "composition.name_requirement");
requirement_value!(
    crate::Contract,
    ContractRequirement,
    "composition.contract_requirement"
);

pub(crate) fn merge_contracts(
    requirements: Vec<Requirement<crate::Contract>>,
) -> Result<Vec<Requirement<crate::Contract>>> {
    let mut positions = BTreeMap::<String, usize>::new();
    let mut merged: Vec<Requirement<crate::Contract>> = Vec::new();
    for requirement in requirements {
        let name = requirement.target.interface.key();
        requirement.target.validate()?;
        if let Some(position) = positions.get(&name) {
            let old = &mut merged[*position];
            if old.target.fingerprint()? != requirement.target.fingerprint()? {
                return Err(crate::Error::ContractMismatch(name));
            }
            if requirement.presence == Presence::Required {
                old.presence = Presence::Required;
            }
        } else {
            positions.insert(name, merged.len());
            merged.push(requirement);
        }
    }
    Ok(merged)
}
