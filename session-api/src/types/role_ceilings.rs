//! 交接权限域在 JSON 使用规范数字键，兼容外层执行记录的 serde flatten。
//!
//! flatten 的内容反序列化器将 JSON 对象键保留为字符串，无法沿用
//! serde_json 对 u64 键的特殊处理；此边界显式恢复身份并拒绝重复键。
use crate::{Id, Role};
use serde::{Deserialize, Deserializer, de};
use std::{collections::BTreeMap, fmt};

pub(super) fn deserialize<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<Id, Role>, D::Error>
where
    D: Deserializer<'de>,
{
    if !deserializer.is_human_readable() {
        return BTreeMap::deserialize(deserializer);
    }
    deserializer.deserialize_map(Ceilings)
}

struct Ceilings;

impl<'de> de::Visitor<'de> for Ceilings {
    type Value = BTreeMap<Id, Role>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("以规范 Run ID 为键的交接权限域")
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: de::MapAccess<'de>,
    {
        let mut ceilings = BTreeMap::new();
        while let Some((key, role)) = map.next_entry::<String, Role>()? {
            let id = key.parse::<Id>().map_err(de::Error::custom)?;
            if key != id.to_string() {
                return Err(de::Error::custom("交接 Run ID 须为规范十进制"));
            }
            if ceilings.insert(id, role).is_some() {
                return Err(de::Error::custom("交接 Run ID 重复"));
            }
        }
        Ok(ceilings)
    }
}
