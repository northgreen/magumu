//! 指令文档 Reader 的固定拥有型协议与离线配置声明。
//! 路径授权由宿主执行；Reader 只收到格式身份和已授权文本。
#![deny(missing_docs)]
use composition_compat::{ComponentValue, PortableValue, component_interface};
use serde::{Deserialize, Serialize};

/// 文档来源组件的启动配置。
#[derive(
    Clone, Debug, Deserialize, Serialize, composition_config::JsonSchema,
)]
#[schemars(crate = "composition_config::schemars")]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// 从当前官方发布物加载扩展格式；源码运行仅提供内置格式。
    pub optional_formats: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            optional_formats: true,
        }
    }
}
/// 扩展 Reader 的可发现身份。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "documents.description", version = 1)]
pub struct Description {
    /// 稳定实现版本，参加解析指纹。
    pub implementation: String,
    /// 由组件拥有的扩展名目录，单个扩展名只准一个 Reader。
    pub extensions: Vec<String>,
}
/// 读取用途；决定文档头是否必需。
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "documents.kind", version = 1)]
pub enum Kind {
    /// 指令全文保持原始文本。
    Instruction,
    /// 技能要求名称与描述。
    Skill,
    /// 用户预设要求名称、描述及可选参数。
    Preset,
}
/// 已授权文件字节的拥有型投影，完全没有文件路径或文件能力。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "documents.input", version = 1)]
pub struct Input {
    /// 来自已发现目录的扩展名。
    pub format: String,
    /// 已通过宿主UTF-8及预算检查的原始文本。
    pub text: String,
    /// 逻辑入口身份。
    pub kind: Kind,
    /// 仅解析有界头；输出正文须为空。
    pub metadata_only: bool,
}
/// 预设参数声明。
#[derive(
    Clone, Debug, PartialEq, Eq, Deserialize, ComponentValue, PortableValue,
)]
#[component_value(name = "documents.parameter", version = 1)]
#[serde(deny_unknown_fields)]
pub struct Parameter {
    /// 参数标识符。
    pub name: String,
    /// 参数的单行说明。
    #[serde(default)]
    pub description: String,
    /// 省略时的字面默认值。
    #[serde(default)]
    pub default: Option<String>,
}
/// 格式解析后的文件级元数据；location由宿主绑定。
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "documents.metadata", version = 1)]
pub struct Metadata {
    /// 调用标识符。
    pub name: String,
    /// 单行用途说明。
    pub description: String,
    /// 可选自述位置，仅用于和宿主规范路径核对。
    pub path: Option<String>,
    /// 模型目录隐藏标记。
    pub disable_model_invocation: bool,
    /// 预设参数。
    pub parameters: Vec<Parameter>,
}
/// 解析结果，正文为原文件的连续后缀。
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "documents.output", version = 1)]
pub struct Output {
    /// 指令读取时为None；技能及预设必有元数据。
    pub metadata: Option<Metadata>,
    /// 原始正文，元数据模式为空。
    pub body: String,
    /// 稳定解析实现版本，与发现值一致。
    pub implementation: String,
}
/// Reader 的业务错误；与桥接/生命周期失败分开。
#[derive(Clone, Debug, PartialEq, Eq, ComponentValue, PortableValue)]
#[component_value(name = "documents.failure", version = 1)]
pub enum Failure {
    /// 当前实现没有声明该格式。
    UnsupportedFormat,
    /// 头缺失、重复字段、无效布尔或必填字段缺失。
    InvalidMetadata,
    /// 文档或元数据头超过协议预算。
    TooLarge,
}
/// 只含固定协议的消费者门面，具体解析业务由可选组件提供。
pub struct DocumentReader;
#[component_interface(
    namespace = "documents",
    name = "reader",
    version = 1,
    portable
)]
impl DocumentReader {
    /// 协议桩只供生成契约；宿主须取得受管组件的真实对象。
    pub fn describe(&self) -> composition_compat::Result<Description> {
        Err(composition_compat::Error::InvalidOperation(
            "Reader implementation required".into(),
        ))
    }
    /// 同源合同生成客户端，解析实现始终留在组件内。
    pub fn read(
        &self,
        input: Input,
    ) -> composition_compat::Result<Result<Output, Failure>> {
        let _ = input;
        Err(composition_compat::Error::InvalidOperation(
            "Reader implementation required".into(),
        ))
    }
}
