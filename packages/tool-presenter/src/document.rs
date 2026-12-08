//! 工具展示与 TUI 共用的拥有型文档协议，不依赖窗口或主题实现

#[derive(
    Clone,
    Debug,
    Default,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "ui.document", version = 2)]
#[serde(default, deny_unknown_fields)]
/// 严格拥有型内容协议；blocks 与 lines/items/pages 互斥
pub struct Document {
    /// 文本、卡片和表格块
    pub blocks: Vec<DocumentBlock>,
    /// 无块模式的逻辑正文行
    pub lines: Vec<DocumentLine>,
    /// 只读列表条目
    pub items: Vec<DocumentItem>,
    /// 拥有型分页
    pub pages: Vec<Vec<DocumentLine>>,
}
#[derive(
    Clone,
    Debug,
    Default,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "ui.document.style", version = 2)]
#[serde(default, deny_unknown_fields)]
/// 语义组引用；具体颜色由宿主主题决定
pub struct DocumentStyle {
    /// 按顺序叠加的语义组
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    /// 保留字段；任何非空值均由宿主拒绝
    pub foreground: Option<String>,
    /// 保留字段；必须为 None
    pub background: Option<String>,
    /// 支持的文字效果位
    pub add: u16,
    /// 保留字段；必须为零
    pub remove: u16,
}
#[derive(
    Clone,
    Debug,
    Default,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "ui.document.span", version = 2)]
#[serde(default, deny_unknown_fields)]
/// 一段拥有型原文及语义样式
pub struct DocumentSpan {
    /// UTF-8 原文
    pub text: String,
    /// 片段语义样式
    pub style: DocumentStyle,
}
#[derive(
    Clone,
    Debug,
    Default,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "ui.document.line", version = 2)]
#[serde(default, deny_unknown_fields)]
/// 未折行的逻辑源行
pub struct DocumentLine {
    /// 按原文顺序排列的片段
    pub spans: Vec<DocumentSpan>,
    /// 行基础样式
    pub style: DocumentStyle,
    /// None 或 left/center/right
    pub alignment: Option<String>,
}
#[derive(
    Clone,
    Debug,
    Default,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "ui.document.item", version = 2)]
#[serde(default, deny_unknown_fields)]
/// 只读列表条目，不携带执行能力
pub struct DocumentItem {
    /// 原文
    pub text: String,
    /// 语义样式
    pub style: DocumentStyle,
}
#[derive(
    Clone,
    Debug,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
    composition_compat::PortableValue,
)]
#[component_value(name = "ui.document.block", version = 2)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
/// 文本、卡片和表格的稳定协议
pub enum DocumentBlock {
    /// 无容器装饰的逻辑行
    Text {
        /// 逻辑源行
        lines: Vec<DocumentLine>,
    },
    /// 宿主绘制的语义卡片
    Card {
        /// 卡片正文
        #[serde(default)]
        lines: Vec<DocumentLine>,
        /// 子块
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        blocks: Vec<DocumentBlock>,
        /// 卡片基础样式
        #[serde(default)]
        style: DocumentStyle,
        /// 四边内边距；默认一列
        #[serde(default = "default_padding")]
        padding: u16,
    },
    /// 保留列与单元格语义的表格
    Table {
        /// 非空表头
        headings: Vec<DocumentLine>,
        /// 与表头等列数的各行
        rows: Vec<Vec<DocumentLine>>,
    },
}
fn default_padding() -> u16 {
    1
}
impl Document {
    /// 按 str::lines 构造无样式正文；宿主接收时统一校验预算
    pub fn text(text: &str) -> Self {
        Self {
            lines: text
                .lines()
                .map(|text| DocumentLine {
                    spans: vec![DocumentSpan {
                        text: text.into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }
}
