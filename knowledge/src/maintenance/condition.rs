//! 条件协议是结构化数据，检查器不获得对话、shell或隐式网络能力。
use super::*;
use composition_compat::{GuestContext, ObjectRef, component_interface};
use std::{collections::BTreeMap, rc::Rc};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[serde(deny_unknown_fields)]
#[component_value(name = "knowledge.condition", version = 1)]
pub struct Condition {
    pub checker: String,
    pub arguments: BTreeMap<String, String>,
}
impl Condition {
    /// String仅是已有SQLite payload边缘；调用组件时始终使用类型化Condition。
    pub fn parse(text: &str) -> Result<Self> {
        if let Some(path) = text.strip_prefix("file_exists:") {
            if path.is_empty() || path.len() > 4096 {
                return Err(Error::Invalid("file_exists路径边界".into()));
            }
            return Ok(Self {
                checker: "file_exists".into(),
                arguments: BTreeMap::from([("path".into(), path.into())]),
            });
        }
        let condition: Self = serde_json::from_str(text)
            .map_err(|_| Error::Invalid("condition需结构化checker/arguments".into()))?;
        if condition.checker.is_empty()
            || condition.checker.len() > 128
            || condition.checker.chars().any(char::is_control)
            || condition.arguments.len() > 16
            || condition
                .arguments
                .iter()
                .any(|(k, v)| k.len() > 128 || v.len() > 4096)
        {
            return Err(Error::Invalid("condition边界".into()));
        }
        Ok(condition)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ComponentValue)]
#[component_value(name = "knowledge.condition_observation", version = 1)]
pub struct ConditionObservation {
    pub evidence: Option<String>,
    pub next_check_ms: u64,
}
/// 可由外置Lua/native实现相同契约；没有执行任意shell的方法。
#[derive(composition_host::Component)]
pub struct ConditionService {
    #[input]
    pub checker: Rc<dyn ConditionChecker>,
}
#[component_interface(namespace = "knowledge", name = "condition", version = 1)]
impl ConditionService {
    pub async fn check(
        &self,
        context: GuestContext,
        condition: Condition,
        control: ObjectRef<ConditionCancellation>,
    ) -> composition_compat::Result<Result<ConditionObservation>> {
        let control = ConditionCancellationClient::new(control.object, context)?;
        let cancel = tokio_util::sync::CancellationToken::new();
        let result = tokio::select! {
            biased;
            _ = control.wait() => Err(Error::Cancelled),
            result = self.checker.check(condition, cancel.clone()) => result,
        };
        cancel.cancel();
        Ok(result)
    }
}
pub struct ConditionCancellation {
    pub token: tokio_util::sync::CancellationToken,
}
#[component_interface(namespace = "knowledge", name = "condition_cancel", version = 1)]
impl ConditionCancellation {
    pub async fn wait(&self) -> composition_compat::Result<()> {
        self.token.cancelled().await;
        Ok(())
    }
}
impl KnowledgeStore {
    pub fn condition_due(&self, id: u64, revision: u64, now_ms: u64) -> Result<bool> {
        Ok(self.db.borrow().query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM condition_checks WHERE id=?1 AND revision=?2 AND next_check>?3)",
            rusqlite::params![id, revision, now_ms], |row| row.get(0),
        )?)
    }
}
