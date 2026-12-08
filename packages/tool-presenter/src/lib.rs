//! 真实只读工具展示器的单源实现；内置与 FFI 共用协议和业务方法
#![deny(missing_docs)]
mod defaults;
mod execution;
pub use execution::{DisplayFailure, ExecutionView};
pub mod document;
mod highlight;
#[cfg(test)]
mod page_tests;
pub mod syntax;
mod text;
mod worker;
use composition_compat::{Component, component_interface};
use composition_compat::{Error, Result};
use document::{Document, DocumentBlock, DocumentLine};
use std::{
    cell::RefCell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
type Engine = Arc<Mutex<RefCell<highlight::Engine>>>;

static HIGHLIGHTS: AtomicU64 = AtomicU64::new(0);
/// 最小宿主的本地引擎计数；此 crate 已无 grammar，固定保持零。
/// 外置语法调用由 TUI 的 statistics.highlight 单独计数。
pub fn highlight_count() -> u64 {
    HIGHLIGHTS.load(Ordering::Relaxed)
}
/// 受管有限计算线程，取消和返回前始终回收线程。
pub async fn compute<T: Send + 'static>(
    work: impl FnOnce() -> composition_compat::Result<T> + Send + 'static,
) -> composition_compat::Result<T> {
    worker::run(work).await
}
/// 将任意文本转成可安全显示的数据，不执行控制字符。
pub fn safe_text(text: &str) -> String {
    safe(text)
}
/// 完整代码着色；超过既有 64KiB 预算只降级样式，不裁剪正文
pub fn highlight_code(source: &str, language: &str) -> Vec<DocumentLine> {
    highlight::code(source, language)
        .into_iter()
        .map(Into::into)
        .collect()
}
/// 流式着色；完整围栏闭合后应使用 highlight_code 重新验证
pub fn highlight_stream(source: &str, language: &str) -> Vec<DocumentLine> {
    highlight::stream(source, language)
        .into_iter()
        .map(Into::into)
        .collect()
}
/// 只读默认展示组件；工厂仅构造空状态，不初始化计算线程
#[derive(Default, Component)]
#[component(portable, input_name = "ui.execution_presenter.inputs")]
pub struct ToolPresenter {
    // 组件持有缓存；动态退役时 grammar/query 与结果一起释放
    #[state]
    engine: Engine,
}
#[component_interface(
    namespace = "ui",
    name = "execution_presenter",
    version = 1,
    portable
)]
impl ToolPresenter {
    /// 在受管计算线程构造文档；不读取文件、不重新执行工具
    ///
    /// 无效请求或超出 8MiB 文档返回 InvalidOperation；取消仍排空计算线程
    pub async fn project(
        &self,
        request: Request,
    ) -> composition_compat::Result<Document> {
        request.validate().map_err(foreign)?;
        worker::project(request, self.engine.clone()).await
    }
}
/// 从已接受工具记录构造原生/外部共用的只读文档
///
/// 不在此校验传输预算；接收端仍执行自身的文档校验
pub fn project_document(source: &ExecutionView, mode: Mode) -> Document {
    project_with(source, mode, highlight::code)
}
/// 外置展示器复用同一工具投影，只注入拥有型语法结果。
pub async fn project_highlighted<H>(
    request: Request,
    mut highlighter: H,
) -> composition_compat::Result<Document>
where
    H: FnMut(&str, &str) -> Vec<DocumentLine> + Send + 'static,
{
    request.validate().map_err(foreign)?;
    compute(move || {
        Ok(project_with(
            &request.execution,
            request.mode,
            |source, name| {
                highlighter(source, name)
                    .into_iter()
                    .map(text::Line::from)
                    .collect()
            },
        ))
    })
    .await
}
fn project_with(
    source: &ExecutionView,
    mode: Mode,
    code: impl FnMut(&str, &str) -> Vec<text::Line<'static>>,
) -> Document {
    Document {
        blocks: vec![DocumentBlock::Text {
            lines: defaults::project(source, mode == Mode::Detail, code)
                .into_iter()
                .map(Into::into)
                .collect(),
        }],
        ..Default::default()
    }
}
#[derive(
    Clone,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "ui.execution_presentation.request", version = 1)]
#[serde(deny_unknown_fields)]
/// 不包含执行能力的工具结果快照
pub struct Request {
    /// 必须为 1
    pub version: u32,
    /// 紧凑卡片或完整详情
    pub mode: Mode,
    /// 只读快照内容标识，不是授权令牌
    pub content_version: String,
    /// 原 Run/call/session/generation 的已接受执行记录
    pub execution: ExecutionView,
}
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "ui.tool_presenter.mode", version = 2)]
#[serde(rename_all = "snake_case")]
/// 独立缓存的展示模式
pub enum Mode {
    /// 会话折叠卡片
    Compact,
    /// 完整详情
    Detail,
}
/// 将展示器绑定到宿主签发的原工具代次；名称本身不能证明来源
#[derive(
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[serde(deny_unknown_fields)]
#[component_value(name = "ui.tool_presenter.registration", version = 2)]
pub struct Registration {
    /// 原工具名称
    pub tool: String,
    /// 工具提供者 generation，不是展示请求版本
    pub generation: u64,
}
impl Request {
    /// 校验 version=1 及非空、最多 128 字节的标识。
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 {
            return Err(Error::InvalidOperation(
                "工具展示：未知展示请求版本".into(),
            ));
        }
        if self.content_version.is_empty() || self.content_version.len() > 128 {
            return Err(Error::InvalidOperation(
                "工具展示：展示内容版本无效".into(),
            ));
        }
        Ok(())
    }
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
fn safe(text: &str) -> String {
    if !text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return text.to_owned();
    }
    text.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                '�'
            } else {
                c
            }
        })
        .collect()
}
