//! 官方语法实现；Tree-sitter 与全部 grammar 只进入外置模块。
#![deny(missing_docs)]
mod highlight;
pub mod presenter;
// 语义行构造保持同一来源，既不复制投影方法，也不引入 TUI。
#[path = "../../tool-presenter/src/text.rs"]
#[allow(dead_code)]
mod text;
/// 只供独立 grammar 合同测试检查查询配置，不由普通宿主依赖。
pub fn configuration(
    name: &str,
) -> Option<tree_sitter_highlight::HighlightConfiguration> {
    highlight::configuration(name)
}
use magumu_tool_presenter::document;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    cell::RefCell,
    sync::{Arc, Mutex},
};
static HIGHLIGHTS: AtomicU64 = AtomicU64::new(0);
fn record_highlight() {
    HIGHLIGHTS.fetch_add(1, Ordering::Relaxed);
}
fn safe(text: &str) -> String {
    magumu_tool_presenter::safe_text(text)
}

/// 完整源码高亮，复用原预算、缓存与 grammar/query 实现。
pub fn code(source: &str, language: &str) -> Vec<document::DocumentLine> {
    highlight::code(source, language)
        .into_iter()
        .map(Into::into)
        .collect()
}
/// 开放围栏的流式高亮，闭合后仍通过完整语法重算。
pub fn stream(source: &str, language: &str) -> Vec<document::DocumentLine> {
    highlight::stream(source, language)
        .into_iter()
        .map(Into::into)
        .collect()
}

/// 一个组件代次独占的 grammar/query 与结果缓存；最后租约释放时完整析构。
#[derive(Clone, Default)]
pub struct Highlighter(Arc<Mutex<RefCell<highlight::Engine>>>);
impl Highlighter {
    /// 完整代码计算；缓存和查询都绑定此对象，DLL 静态存储只保存引擎资源。
    pub fn code(
        &self,
        source: &str,
        name: &str,
    ) -> Vec<document::DocumentLine> {
        let engine = self.0.lock().expect("syntax engine");
        highlight::code_with(&engine, source, name)
            .into_iter()
            .map(Into::into)
            .collect()
    }
    /// 流式尾部计算，保持原 32 行重着色策略。
    pub fn stream(
        &self,
        source: &str,
        name: &str,
    ) -> Vec<document::DocumentLine> {
        let engine = self.0.lock().expect("syntax engine");
        highlight::stream_with(&engine, source, name)
            .into_iter()
            .map(Into::into)
            .collect()
    }
}
/// 官方只读语法组件，所有输入和输出都是有界拥有型数据。
#[derive(Default, composition_compat::Component)]
#[component(portable, input_name = "ui.official_syntax.inputs")]
pub struct Syntax {
    #[state]
    highlighter: Highlighter,
}
#[composition_compat::component_interface(
    namespace = "ui",
    name = "syntax",
    version = 1,
    portable
)]
impl Syntax {
    /// 在组件调用阶段计算；调用方保持此代码代次租约直到结果交付。
    pub async fn highlight(
        &self,
        request: magumu_tool_presenter::syntax::Request,
    ) -> composition_compat::Result<Vec<document::DocumentLine>> {
        request.validate()?;
        let highlighter = self.highlighter.clone();
        magumu_tool_presenter::compute(move || {
            Ok(if request.live {
                highlighter.stream(&request.source, &request.language)
            } else {
                highlighter.code(&request.source, &request.language)
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_component_releases_its_grammar_and_result_cache() {
        let engine = Highlighter::default();
        let weak = Arc::downgrade(&engine.0);
        assert!(!engine.code("fn main() {}", "rust").is_empty());
        assert!(!engine.stream("fn main() {", "rust").is_empty());
        drop(engine);
        assert!(weak.upgrade().is_none());
    }
}
