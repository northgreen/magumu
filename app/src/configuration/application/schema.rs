//! 应用清单判别字段的 Schema 元数据。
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
