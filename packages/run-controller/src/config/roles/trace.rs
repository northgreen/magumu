//! 合成器的操作记录；有效值始终来自同一次 apply。
use super::*;
use magumu_session_api::role_inspection::{RoleFieldChange, RoleFieldSource};
use serde_json::Value;

#[derive(Clone, Debug, Default)]
pub(super) struct Trace {
    pub sources: Vec<RoleFieldSource>,
    pub changes: Vec<RoleFieldChange>,
}

fn fields(role: &Role) -> serde_json::Map<String, Value> {
    let mut fields = serde_json::to_value(role)
        .expect("Role字段可序列化")
        .as_object()
        .expect("Role是对象")
        .clone();
    for field in ["disabled_tools", "disabled_capabilities"] {
        fields.entry(field).or_insert_with(|| Value::Array(vec![]));
    }
    fields
}

fn identity(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or_else(|| value["id"].as_str().expect("权限规则具有字符串id"))
}

impl Trace {
    pub fn seed(role: &Role, kind: &str) -> Self {
        let mut trace = Self::default();
        for (field, value) in fields(role) {
            trace.source(&field, None, &role.name, kind);
            if let Some(items) = value.as_array() {
                for item in items {
                    trace.source(
                        &field,
                        Some(identity(item)),
                        &role.name,
                        kind,
                    );
                }
            }
        }
        trace
    }

    fn source(
        &mut self,
        field: &str,
        item: Option<&str>,
        role: &str,
        kind: &str,
    ) {
        self.sources.retain(|source| {
            source.field != field || source.item.as_deref() != item
        });
        self.sources.push(RoleFieldSource {
            field: field.into(),
            item: item.map(str::to_owned),
            role: role.into(),
            kind: kind.into(),
        });
    }

    fn change(
        &mut self,
        field: &str,
        item: Option<&str>,
        role: &str,
        operation: &str,
    ) {
        self.changes.push(RoleFieldChange {
            field: field.into(),
            item: item.map(str::to_owned),
            role: role.into(),
            operation: operation.into(),
        });
    }

    pub fn reset(&mut self, role: &Role) {
        self.sources = Self::seed(role, "replace_default").sources;
        self.change("*", None, &role.name, "reset");
    }

    pub fn applied(&mut self, before: &Role, after: &Role, raw: &RawRole) {
        let before = fields(before);
        let declaration = serde_json::to_value(raw).expect("RawRole可序列化");
        let object = declaration.as_object().expect("RawRole是对象");
        for (field, value) in object {
            if matches!(field.as_str(), "extends" | "mode") || value.is_null() {
                continue;
            }
            self.source(field, None, &raw.name, "declaration");
            let Some(items) = value.as_array() else {
                self.change(field, None, &raw.name, "set");
                continue;
            };
            self.collection(field, items, before.get(field), &raw.name);
        }
        // 提示词来源互斥；被另一来源清除的字段也归当前声明。
        for field in ["system_prompt", "system_prompt_file"] {
            if raw.system_prompt.is_some() || raw.system_prompt_file.is_some() {
                self.source(field, None, &after.name, "declaration");
            }
        }
    }

    fn collection(
        &mut self,
        field: &str,
        items: &[Value],
        before: Option<&Value>,
        role: &str,
    ) {
        if items.is_empty() {
            self.sources.retain(|source| {
                source.field != field || source.item.is_none()
            });
            self.change(field, None, role, "clear");
            return;
        }
        for item in items {
            let id = identity(item);
            let existed =
                before.and_then(Value::as_array).is_some_and(|items| {
                    items.iter().any(|old| identity(old) == id)
                });
            let operation = if field.starts_with("disabled_") {
                "disable"
            } else if existed {
                "override"
            } else {
                "add"
            };
            self.source(field, Some(id), role, "declaration");
            self.change(field, Some(id), role, operation);
        }
    }
}
