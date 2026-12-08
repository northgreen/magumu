//! 只读语法能力合同；此模块完全不链接解释器或 grammar。
use crate::document::DocumentLine;

/// 官方语法服务的固定身份。
pub const INTERFACE: &str = "ui.syntax/v1";
/// 官方组件的空名义输入身份。
pub const INPUTS: &str = "ui.official_syntax.inputs/v1";
/// 单块源码的 UTF-8 字节上限；超限正文由宿主完整呈现为纯文本。
pub const MAX_SOURCE_BYTES: usize = 64 * 1024;

/// 一次冻结的代码着色请求，正文始终完整保留。
#[derive(
    Clone, composition_compat::ComponentValue, composition_compat::PortableValue,
)]
#[component_value(name = "ui.syntax.request", version = 1)]
pub struct Request {
    /// 原始代码，不包含终端转义执行能力。
    pub source: String,
    /// 明确语言名称；未知名称由实现返回纯文本语义。
    pub language: String,
    /// 围栏仍处于流式输入中。
    pub live: bool,
}
impl Request {
    /// 在组件准入边界约束源码解析预算和语言身份。
    pub fn validate(&self) -> composition_compat::Result<()> {
        if self.source.len() > MAX_SOURCE_BYTES || self.language.len() > 128 {
            return Err(composition_compat::Error::InvalidOperation(
                "语法请求超过预算".into(),
            ));
        }
        Ok(())
    }
}
/// 宿主合同门面；调用的实现由外置组件提供。
pub struct Syntax;
#[composition_compat::component_interface(
    namespace = "ui",
    name = "syntax",
    version = 1,
    portable
)]
impl Syntax {
    /// 仅用于生成合同与客户端；实例只提供最小语义文本。
    pub async fn highlight(
        &self,
        request: Request,
    ) -> composition_compat::Result<Vec<DocumentLine>> {
        request.validate()?;
        Ok(crate::highlight_code(&request.source, &request.language))
    }
}
