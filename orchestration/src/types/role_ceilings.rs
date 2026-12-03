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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentSettings, ConversationTurn, Execution, TaskState};
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn flattened_turn_preserves_every_handoff_role(run in any::<Id>()) {
            let expected = BTreeMap::from([
                (run, AgentSettings::demo().roles.remove(0)),
            ]);
            let turn = ConversationTurn {
                session: 1,
                execution: Execution {
                    id: 2,
                    title: "恢复交接权限域".into(),
                    assigned: Some(3),
                    state: TaskState::Completed,
                    revision: 0,
                    lease: 1,
                    attempts: vec![run],
                    result: None,
                    error: None,
                    authority: None,
                    ceiling: None,
                    blocks: vec![],
                    handoff_ceilings: expected.clone(),
                },
            };
            let encoded = serde_json::to_vec(&turn).unwrap();
            let restored: ConversationTurn = serde_json::from_slice(
                &encoded,
            ).unwrap();
            prop_assert_eq!(restored.execution.handoff_ceilings, expected);
        }

        #[test]
        fn numeric_aliases_and_duplicate_ids_fail_closed(run in any::<Id>()) {
            let role = serde_json::to_string(
                &AgentSettings::demo().roles.remove(0),
            ).unwrap();
            let alias = format!(
                "{{\"handoff_ceilings\":{{\"0{run}\":{role}}}}}",
            );
            let duplicate = format!(
                "{{\"handoff_ceilings\":{{\"{run}\":{role},\"{run}\":{role}}}}}",
            );
            prop_assert!(serde_json::from_str::<Fields>(&alias).is_err());
            prop_assert!(serde_json::from_str::<Fields>(&duplicate).is_err());
        }
    }

    #[derive(Deserialize)]
    struct Fields {
        #[serde(rename = "handoff_ceilings", deserialize_with = "deserialize")]
        _ceilings: BTreeMap<Id, Role>,
    }
}
