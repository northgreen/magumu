//! 应用所有的编辑器关联声明；字符上限和控制字符规则共用同一入口。
use serde_json::Value;

/// 关联 URI 仅作为编辑器元数据；运行时零网络读取。
pub(crate) fn schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "description": "编辑器关联；1..4096 字符，拒绝控制字符，运行时不访问 URI。",
        "type": "string",
        "minLength": 1,
        "maxLength": 4096,
        "not": {"pattern": "[\\u0000-\\u001F\\u007F-\\u009F]"}
    })
}

/// 与声明一致地按 Unicode 字符计数，拒绝 C0、DEL 和 C1 控制字符。
pub(crate) fn parse(value: &Value) -> Result<String, &'static str> {
    let reference = value
        .as_str()
        .filter(|text| {
            !text.is_empty()
                && text.chars().count() <= 4096
                && !text.chars().any(char::is_control)
        })
        .ok_or(concat!(
            "$schema must be a nonempty string ",
            "of at most 4096 characters without control characters"
        ))?;
    Ok(reference.to_owned())
}
