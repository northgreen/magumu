//! 显式限用途内容采集：structure隐藏字符串，body保留结构脱敏后的普通正文。
//! 半帧、坏JSON、未知键、图片与opaque推理没有原文落盘路径。
use super::*;
use serde_json::Value;

/// 内容采集显式配置；默认关闭，body须显式选择且限定用途。
#[derive(
    Clone, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(default, deny_unknown_fields)]
pub struct CaptureSettings {
    /// structure仅字段形状；body保留脱敏后的普通正文及完整工具参数。
    pub mode: CaptureMode,
    /// 显式开启结构投影或脱敏正文采集，默认关闭。
    pub enabled: bool,
    /// 明确用途范围；开启时至少一项，最多七项且禁止重复。
    pub purposes: Vec<Purpose>,
    /// 每请求投影字节上限，1..262144，默认65536。
    #[schemars(range(min = 1, max = 262144))]
    pub max_bytes: u64,
    /// 全部保留记录内容字节上限，1..67108864，默认8388608。
    #[schemars(range(min = 1, max = 67108864))]
    pub max_total_bytes: u64,
}
impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            mode: CaptureMode::Structure,
            enabled: false,
            purposes: vec![],
            max_bytes: 65536,
            max_total_bytes: 8_388_608,
        }
    }
}
/// 显式内容采集方式，默认保守结构投影。
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
    PartialEq,
    Eq,
)]
#[serde(rename_all = "snake_case")]
#[component_value(name = "model.network.audit_capture_mode", version = 1)]
pub enum CaptureMode {
    /// 所有字符串遮盖，只检视字段形状。
    #[default]
    Structure,
    /// 完整解析后脱敏，普通正文保留。
    Body,
}
impl CaptureSettings {
    pub(super) fn validate(&self) -> Result<()> {
        if !(1..=262144).contains(&self.max_bytes)
            || !(1..=67108864).contains(&self.max_total_bytes)
            || self.purposes.len() > 7
            || (self.enabled && self.purposes.is_empty())
            || self.purposes.iter().enumerate().any(|(index, purpose)| {
                self.purposes[..index].contains(purpose)
            })
        {
            return Err(Error::Configuration(
                "network audit capture scope/limit".into(),
            ));
        }
        Ok(())
    }
}
/// 请求或响应结构投影。
#[derive(
    Clone,
    Copy,
    Debug,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "model.network.audit_direction", version = 1)]
pub enum Direction {
    /// 发送到对端的请求；凭据过滤先于任何内容持久化。
    Request,
    /// 从对端接收的响应；按实际可观察的传输边界记录。
    Response,
}
/// 一个已脱敏JSON片段；具体正文语义由mode声明。
#[derive(
    Clone,
    Debug,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "model.network.audit_body_part", version = 1)]
pub struct BodyPart {
    /// structure隐藏所有字符串，body保留脱敏后的普通正文。
    #[serde(default)]
    pub mode: CaptureMode,
    /// 从零开始的分块页号。
    pub index: u32,
    /// 请求或响应。
    pub direction: Direction,
    /// 至多16KiB的已脱敏JSON片段，分页连接可还原安全投影。
    pub json: String,
}
/// 单块内容页，不拼接整段响应。
#[derive(Clone, Debug, composition_compat::ComponentValue)]
#[component_value(name = "model.network.audit_body_page", version = 1)]
pub struct BodyPage {
    /// 当前页，末尾为空。
    pub part: Option<BodyPart>,
    /// 下一页号。
    pub next: Option<u32>,
    /// 有内容被拒绝、截断或持久化失败。
    pub gap: bool,
}
pub(super) fn project(bytes: &[u8]) -> std::result::Result<String, Failure> {
    if bytes.len() > 65536 {
        return Err(Failure::Capacity);
    }
    // 先完整协议解析；任何解析失败都禁止回退为原始文本。
    let value = parse(bytes)?;
    let mut nodes = 0;
    let protected = redact(&value, 0, &mut nodes)?;
    let output = serde_json::to_string(&protected)
        .map_err(|_| Failure::InvalidMetadata)?;
    if output.len() > 16384 {
        return Err(Failure::Capacity);
    }
    Ok(output)
}
pub(super) fn project_body(
    bytes: &[u8],
    purpose: Purpose,
    secrets: &[String],
) -> std::result::Result<String, Failure> {
    if bytes.len() > 65536 {
        return Err(Failure::Capacity);
    }
    let value = parse(bytes)?;
    if !super::redaction::recognized(purpose, &value) {
        return Err(Failure::InvalidMetadata);
    }
    let protected = super::redaction::body(&value, secrets)?;
    let output = serde_json::to_string(&protected)
        .map_err(|_| Failure::InvalidMetadata)?;
    if output.len() > 65536 {
        return Err(Failure::Capacity);
    }
    Ok(output)
}
fn redact(
    value: &Value,
    depth: u32,
    nodes: &mut u32,
) -> std::result::Result<Value, Failure> {
    *nodes += 1;
    if depth > 32 || *nodes > 4096 {
        return Err(Failure::Capacity);
    }
    Ok(match value {
        Value::String(_) => Value::String("[REDACTED]".into()),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact(item, depth + 1, nodes))
                .collect::<std::result::Result<_, _>>()?,
        ),
        Value::Object(fields) => {
            let mut out = serde_json::Map::new();
            let mut hidden = 0;
            for (key, value) in fields {
                if sensitive(key) {
                    out.insert(key.to_ascii_lowercase(), "[REDACTED]".into());
                } else if allowed(key) {
                    out.insert(key.clone(), redact(value, depth + 1, nodes)?);
                } else {
                    hidden += 1;
                }
            }
            if hidden > 0 {
                out.insert("_redacted_fields".into(), hidden.into());
            }
            Value::Object(out)
        }
        other => other.clone(),
    })
}
pub(super) fn parse(bytes: &[u8]) -> std::result::Result<Value, Failure> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| Failure::InvalidMetadata)?;
    crate::settings::parse_document(text).map_err(|_| Failure::InvalidMetadata)
}
fn sensitive(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "authorization"
            | "cookie"
            | "set-cookie"
            | "code"
            | "access_token"
            | "refresh_token"
            | "id_token"
            | "client_secret"
            | "password"
            | "api_key"
            | "token"
            | "url"
            | "image_url"
            | "image"
            | "encrypted_content"
            | "reasoning"
            | "reasoning_content"
            | "opaque"
    )
}
fn allowed(key: &str) -> bool {
    matches!(
        key,
        "model"
            | "messages"
            | "input"
            | "output"
            | "role"
            | "content"
            | "text"
            | "type"
            | "choices"
            | "delta"
            | "message"
            | "index"
            | "finish_reason"
            | "usage"
            | "prompt_tokens"
            | "completion_tokens"
            | "total_tokens"
            | "input_tokens"
            | "output_tokens"
            | "cached_tokens"
            | "data"
            | "error"
            | "status"
            | "expires_in"
            | "token_type"
            | "scope"
            | "tools"
            | "function"
            | "name"
            | "arguments"
            | "results"
            | "dimensions"
            | "embedding"
            | "response"
            | "stream"
            | "max_tokens"
            | "max_output_tokens"
    )
}
