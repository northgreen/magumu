//! 配置、目录和命令共用的身份字符集及Schema，模型只在首个斜杠拆分。
use crate::{Error, Result};
use schemars::{Schema, SchemaGenerator};
const CONTROL_PATTERN: &str = r"[\x00-\x1F\x7F-\x9F]";
const NAME_PATTERN: &str = concat!(
    r"^[^\s\x00-\x1F\x7F-\x9F]",
    r"(?:[^\x00-\x1F\x7F-\x9F]*[^\s\x00-\x1F\x7F-\x9F])?$",
);
/// 供应商身份是最多128字节的ASCII键，保留原始大小写。
pub fn valid_provider_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}
/// 有效模型名保留原始ID字符，拒绝空白边界、BOM及控制字符。
pub fn valid_model_name(value: &str) -> bool {
    valid_remote_id(value)
        && value.trim() == value
        && !value.starts_with('\u{feff}')
        && !value.ends_with('\u{feff}')
}
/// 远端ID保持原样；须含有效文字，最多256 UTF-8字节，拒绝控制字符。
pub fn valid_remote_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && !value.chars().any(char::is_control)
        && value.chars().any(|c| !c.is_whitespace() && c != '\u{feff}')
}
/// 只在第一个斜杠分隔供应商；余下全部属于模型ID。
pub fn split_reference(value: &str) -> Result<(&str, &str)> {
    let (provider, model) = value.split_once('/').ok_or_else(|| {
        Error::Configuration("模型引用须为 provider/model".into())
    })?;
    if !valid_provider_id(provider)
        || !valid_model_name(model)
        || value.len() > 256
    {
        return Err(Error::Configuration("模型引用身份无效".into()));
    }
    Ok((provider, model))
}
/// 有效别名Schema；UTF-8字节总预算由运行时组合检查。
pub fn name_schema(_: &mut SchemaGenerator) -> Schema {
    schemars::json_schema!({
        "type": "string",
        "minLength": 1,
        "maxLength": 256,
        "pattern": NAME_PATTERN,
        "allOf": [
            {"not": {"pattern": CONTROL_PATTERN}},
            {"not": {"pattern": r"^\s|\s$"}}
        ]
    })
}
/// 远端IDSchema；字符数上限是UTF-8字节上限的必要条件。
pub fn remote_schema(_: &mut SchemaGenerator) -> Schema {
    schemars::json_schema!({
        "type": "string",
        "minLength": 1,
        "maxLength": 256,
        "allOf": [
            {"not": {"pattern": CONTROL_PATTERN}},
            {"pattern": r"^[^\x00-\x1F\x7F-\x9F]+$"},
            {"pattern": r"[^\s]"}
        ]
    })
}
/// 必须存在的provider/model字符串，显式null非法。
pub fn reference_schema(_: &mut SchemaGenerator) -> Schema {
    let tail = NAME_PATTERN
        .strip_prefix('^')
        .expect("anchored name pattern");
    let pattern = format!("^[A-Za-z0-9._-]{{1,128}}/{tail}");
    schemars::json_schema!({
        "type": "string",
        "minLength": 3,
        "maxLength": 256,
        "pattern": pattern,
        "allOf": [
            {"not": {"pattern": CONTROL_PATTERN}},
            {"not": {"pattern": r"^\s|\s$"}}
        ]
    })
}
/// Provider与Adapter的短ASCII身份Schema。
pub fn provider_schema(_: &mut SchemaGenerator) -> Schema {
    schemars::json_schema!({
        "type": "string",
        "minLength": 1,
        "maxLength": 128,
        "pattern": "^[A-Za-z0-9._-]+$",
        "not": {"pattern": CONTROL_PATTERN}
    })
}
/// 可空默认引用；null与省略同为未设置。
pub fn optional_reference_schema(generator: &mut SchemaGenerator) -> Schema {
    let reference = reference_schema(generator);
    schemars::json_schema!({
        "anyOf": [reference, {"type": "null"}]
    })
}
