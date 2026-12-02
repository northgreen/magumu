//! Schema 元数据及容器约束；不改动 serde 编码或运行时校验。

/// 角色工具列表无重复且每项非空；不限制注册时的实际工具字符集。
pub(super) fn role_tools(schema: &mut schemars::Schema) {
    schema.insert("uniqueItems".into(), true.into());
    schema.insert(
        "items".into(),
        serde_json::json!({
            "type": "string",
            "minLength": 1
        }),
    );
}

/// 动态键保留数量与运行时共享上限；精确名称仍由 Config::validate 核对。
pub(super) fn retention(schema: &mut schemars::Schema) {
    schema.insert(
        "additionalProperties".into(),
        serde_json::json!({
            "type": "integer",
            "minimum": 0,
            "maximum": super::MAX_RETENTION
        }),
    );
    schema.insert(
        "propertyNames".into(),
        serde_json::json!({
            "minLength": 1,
            "pattern": r"^[^\s\x00-\x1F\x7F](?:[^\x00-\x1F\x7F]*[^\s\x00-\x1F\x7F])?$"
        }),
    );
}

/// 判别字段没有 Rust 成员，沿用所属变体的 Rust 文档说明。
pub(super) fn describe_kind(schema: &mut schemars::Schema) {
    let Some(branches) = schema.get_mut("oneOf").and_then(|v| v.as_array_mut())
    else {
        return;
    };
    for branch in branches {
        let Some(description) = branch.get("description").cloned() else {
            continue;
        };
        if let Some(kind) = branch
            .get_mut("properties")
            .and_then(|v| v.get_mut("kind"))
            .and_then(|v| v.as_object_mut())
        {
            kind.insert("description".into(), description);
        }
    }
}
