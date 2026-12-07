//! 旧采集字段与wire身份；采集逻辑仅在模型领域实现。
use super::*;
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(from = "neutral::CaptureSettings", into = "neutral::CaptureSettings")]
/// 显式内容采集配置，默认关闭；正文模式须显式选择并限定用途。
pub struct CaptureSettings {
    /// structure 隐藏字符串，body 保留安全脱敏后的普通正文和完整工具参数。
    pub mode: CaptureMode,
    /// 是否启用内容采集，开启时须提供至少一个用途。
    pub enabled: bool,
    /// 允许采集的用途，至多七项且须互异。
    pub purposes: Vec<Purpose>,
    /// 每请求投影字节上限，范围为 1..=262144，默认 65536。
    pub max_bytes: u64,
    /// 全部保留记录的内容字节上限，范围为 1..=67108864。
    pub max_total_bytes: u64,
}
impl schemars::JsonSchema for CaptureSettings {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        <neutral::CaptureSettings as schemars::JsonSchema>::schema_name()
    }
    fn json_schema(
        generator: &mut schemars::SchemaGenerator,
    ) -> schemars::Schema {
        <neutral::CaptureSettings as schemars::JsonSchema>::json_schema(
            generator,
        )
    }
}
impl From<CaptureSettings> for neutral::CaptureSettings {
    fn from(value: CaptureSettings) -> Self {
        Self {
            mode: project(value.mode).expect("固定采集模式投影"),
            enabled: value.enabled,
            purposes: project(value.purposes).expect("固定采集用途投影"),
            max_bytes: value.max_bytes,
            max_total_bytes: value.max_total_bytes,
        }
    }
}
impl From<neutral::CaptureSettings> for CaptureSettings {
    fn from(value: neutral::CaptureSettings) -> Self {
        Self {
            mode: project(value.mode).expect("固定采集模式投影"),
            enabled: value.enabled,
            purposes: project(value.purposes).expect("固定采集用途投影"),
            max_bytes: value.max_bytes,
            max_total_bytes: value.max_total_bytes,
        }
    }
}
impl Default for CaptureSettings {
    fn default() -> Self {
        super::project(neutral::CaptureSettings::default())
            .expect("固定审计采集配置投影")
    }
}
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
#[component_value(name = "network.audit_capture_mode", version = 1)]
/// 内容隐私投影策略，由模型权威在完整协议解析后实施。
pub enum CaptureMode {
    /// 默认结构模式：字符串遮盖，只保留允许的协议形状。
    #[default]
    Structure,
    /// 正文模式：保留脱敏后的普通正文，图片与 opaque 推理等敏感内容被过滤。
    Body,
}
#[derive(
    Clone,
    Copy,
    Debug,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "network.audit_direction", version = 1)]
/// 内容投影对应的传输方向。
pub enum Direction {
    /// 发送至对端的请求内容，保存前先过滤凭据。
    Request,
    /// 从对端接收的响应内容，完整解析后按采集模式投影。
    Response,
}
#[derive(
    Clone,
    Debug,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "network.audit_body_part", version = 1)]
/// 已脱敏 JSON 投影的一块，原始响应字节留在传输边界。
pub struct BodyPart {
    /// 当前片段的隐私模式，决定字符串遮盖或脱敏正文语义。
    #[serde(default)]
    pub mode: CaptureMode,
    /// 从零开始的内容块页号。
    pub index: u32,
    /// 该内容块属于请求还是响应。
    pub direction: Direction,
    /// 安全 JSON 投影的分块文本，按页连接可还原完整投影。
    pub json: String,
}
#[derive(Clone, Debug, composition_compat::ComponentValue)]
#[component_value(name = "network.audit_body_page", version = 1)]
/// 单块内容查询结果，以游标和缺口标记表达采集完整性。
pub struct BodyPage {
    /// 当前块，到达内容末尾时为空。
    pub part: Option<BodyPart>,
    /// 下一块页号，末页为空。
    pub next: Option<u32>,
    /// 是否发生内容拒绝、截断或持久化失败。
    pub gap: bool,
}
