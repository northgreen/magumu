//! 可替换Mermaid组件与终端文本后端。颜色仅由主题决定
//! CPU后端不在draw/收键路径运行；超时/取消后不允许迟到结果提交
mod backend;
mod commands;
mod integration;
mod process;
mod service;
pub(crate) use commands::install_commands;
pub(crate) use integration::prepare_markdown;
pub use magumu_diagram_protocol::{Failure, Options, Reply, Request, Row};
pub use service::{DiagramRenderer, DiagramRendererClient, contract, install};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use tokio_util::sync::CancellationToken;

pub use magumu_diagram_protocol::BACKEND;
/// 可替换图表后端接口；失败作为Reply.failure返回以保留原文回退
pub const INTERFACE: &str = "ui.diagram_renderer/v1";

/// 外部renderer仍须通过宿主预算、代次及终端文本校验；组名只允许diagram命名空间
pub fn checked_reply(request: &Request, reply: Reply) -> Reply {
    use unicode_width::UnicodeWidthStr;
    if reply.generation != request.generation {
        return Reply::failed(
            request,
            Failure::StaleGeneration,
            "图表返回修订不匹配",
        );
    }
    if reply.failure.is_none()
        && reply.source_detail != request.options.source_detail
    {
        return Reply::failed(
            request,
            Failure::Backend,
            "图表返回显示模式不匹配",
        );
    }
    let columns = reply
        .rows
        .iter()
        .map(|row| row.text.width())
        .max()
        .unwrap_or(0);
    if reply.rows.len() > request.options.max_rows as usize
        || columns > request.options.max_columns as usize
        || columns.saturating_mul(reply.rows.len())
            > request.options.max_cells as usize
        || reply.columns as usize != columns
        || reply.backend.len() > 256
        || reply.diagnostic.len() > 1024
        || reply.rows.iter().any(|row| {
            !crate::scene::valid_name(&row.group)
                || !row.group.starts_with("diagram.")
                || row.text.chars().any(char::is_control)
        })
    {
        return Reply::failed(
            request,
            Failure::GridBudget,
            "图表返回数据超出宿主预算",
        );
    }
    if reply.failure.is_none()
        && reply.rows.iter().all(|row| row.text.trim().is_empty())
    {
        return Reply::failed(
            request,
            Failure::Backend,
            "图表后端返回空布局，显示源码",
        );
    }
    reply
}

/// 单一文档的提交门：新修订和取消均使旧ticket失效
#[derive(Clone, Default)]
pub struct Generation(Arc<AtomicU64>);
#[derive(Clone)]
pub(crate) struct Preparation {
    current: Generation,
    generation: u64,
}
impl Preparation {
    pub(crate) fn new(current: Generation) -> Self {
        let generation = current.next();
        Self {
            current,
            generation,
        }
    }
    pub(crate) fn accepts(&self) -> bool {
        self.current.accepts(self.generation)
    }
}
impl Generation {
    /// 推进共享代次并返回新ticket，立即使所有旧ticket失效
    pub fn next(&self) -> u64 {
        self.0.fetch_add(1, Ordering::AcqRel) + 1
    }
    /// 以Acquire读取当前代次；只接受与当前值完全相同的ticket
    pub fn accepts(&self, generation: u64) -> bool {
        self.0.load(Ordering::Acquire) == generation
    }
}

/// 后台任务只返回拥有型DTO；不持Ui借用，也不接触用户配置或网络
pub async fn prepare(
    request: Request,
    current: Generation,
    cancel: CancellationToken,
) -> Reply {
    if cancel.is_cancelled() {
        return Reply::failed(&request, Failure::Cancelled, "图表准备已取消");
    }
    if !current.accepts(request.generation) {
        return Reply::failed(
            &request,
            Failure::StaleGeneration,
            "图表修订已失效",
        );
    }
    if let Err(failure) = backend::validate(&request) {
        return Reply::failed(&request, failure, "图表输入校验失败");
    }
    if request.options.source_detail {
        return checked_reply(&request, service::source_detail(&request));
    }
    let work = request.clone();
    let timeout =
        std::time::Duration::from_millis(request.options.timeout_ms.into());
    let worker_cancel = cancel.clone();
    let _cancel_on_drop = cancel.clone().drop_guard();
    let task = tokio::task::spawn_blocking(move || {
        backend::render_cancel(&work, &worker_cancel)
    });
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Reply::failed(&request, Failure::Cancelled, "图表准备已取消"),
        result = tokio::time::timeout(timeout, task) => match result {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => Reply::failed(&request, Failure::Backend, "图表计算任务失败"),
            Err(_) => Reply::failed(&request, Failure::Timeout, "图表准备超时"),
        },
    };
    if !current.accepts(request.generation) {
        return Reply::failed(
            &request,
            Failure::StaleGeneration,
            "拒绝迟到图表修订",
        );
    }
    result
}

/// Markdown已在计算池内；固定默认选项保证同一正文缓存几何不依赖主题
pub(crate) fn markdown_reply(
    source: &str,
    closed: bool,
    prepared: Option<&Reply>,
) -> Vec<crate::components::document::NativeBlock> {
    use crate::components::document::NativeBlock;
    use crate::scene::text::{Line, Style};
    let request = Request {
        source: source.into(),
        generation: 0,
        options: Options::default(),
    };
    let result = closed.then(|| {
        prepared
            .cloned()
            .unwrap_or_else(|| backend::render(&request))
    });
    let status = result
        .as_ref()
        .and_then(|reply| reply.failure.as_ref())
        .map(|failure| format!("Mermaid：{failure:?}，显示源码"))
        .unwrap_or_else(|| "Mermaid：等待闭合围栏".into());
    let Some(reply) = result.filter(|reply| reply.failure.is_none()) else {
        let mut lines =
            vec![Line::styled(status, Style::group("diagram.error"))];
        lines.extend(
            source
                .lines()
                .map(|text| Line::raw(crate::render::safe(text))),
        );
        return vec![NativeBlock {
            lines: lines.into(),
            ..Default::default()
        }];
    };
    vec![NativeBlock {
        clip_grid: !reply.source_detail,
        lines: reply
            .rows
            .into_iter()
            .map(|row| Line::styled(row.text, Style::group(row.group)))
            .collect::<Vec<_>>()
            .into(),
        ..Default::default()
    }]
}
