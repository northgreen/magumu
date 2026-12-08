//! 宿主只负责取消和子进程生命周期；布局及校验复用便携worker库
use super::{Reply, Request};
pub(super) use magumu_diagram_protocol::validate;

pub(super) fn render(request: &Request) -> Reply {
    render_cancel(request, &tokio_util::sync::CancellationToken::new())
}

pub(super) fn render_cancel(
    request: &Request,
    cancel: &tokio_util::sync::CancellationToken,
) -> Reply {
    if let Err(failure) = validate(request) {
        return Reply::failed(
            request,
            failure,
            "Mermaid输入或预算不受支持，保留源码",
        );
    }
    match super::process::run(request, cancel) {
        Ok(text) => magumu_diagram_protocol::validate_grid(request, text),
        Err(failure) => {
            Reply::failed(request, failure, "Mermaid隔离后端失败，保留源码")
        }
    }
}
