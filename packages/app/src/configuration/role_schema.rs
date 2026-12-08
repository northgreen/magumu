//! 根据最终所选角色声明补全默认角色；值域与运行时精确引用一致。
use serde_json::{Value, json};

pub(super) fn annotate(schema: &mut Value, document: &Value) {
    let Some(roles) = document.get("roles").and_then(Value::as_array) else {
        return;
    };
    let names: Vec<_> = roles
        .iter()
        .filter_map(|role| role.get("name").and_then(Value::as_str))
        .collect();
    let field = &mut schema["properties"]["default_role"];
    let mut values = vec![Value::Null];
    values.extend(names.iter().map(|name| json!(name)));
    field["enum"] = json!(values);
    field["examples"] = json!(names.iter().take(3).collect::<Vec<_>>());
}
