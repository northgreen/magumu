//! 旧采集字段与wire身份；采集逻辑仅在模型领域实现。
use super::*;
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(from = "neutral::CaptureSettings", into = "neutral::CaptureSettings")]
pub struct CaptureSettings {
    pub mode: CaptureMode,
    pub enabled: bool,
    pub purposes: Vec<Purpose>,
    pub max_bytes: u64,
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
pub enum CaptureMode {
    #[default]
    Structure,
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
pub enum Direction {
    Request,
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
pub struct BodyPart {
    #[serde(default)]
    pub mode: CaptureMode,
    pub index: u32,
    pub direction: Direction,
    pub json: String,
}
#[derive(Clone, Debug, composition_compat::ComponentValue)]
#[component_value(name = "network.audit_body_page", version = 1)]
pub struct BodyPage {
    pub part: Option<BodyPart>,
    pub next: Option<u32>,
    pub gap: bool,
}
