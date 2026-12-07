//! 独立core所有者；生成协议和装配代码复用现有宏
use super::*;
use composition_compat::{
    Contract, ExportObject, GuestContext, Result, component_interface,
};
use composition_host::Application;
use std::sync::Mutex;

#[derive(Clone)]
/// 提供者代次内共享的双worker配额和有界成功缓存，不持Ui或解释器引用
pub struct RendererState {
    active: Arc<tokio::sync::Semaphore>,
    cache: Arc<Mutex<Vec<(String, Options, Reply)>>>,
}
impl RendererState {
    fn bounded() -> Self {
        Self {
            active: Arc::new(tokio::sync::Semaphore::new(2)),
            cache: Arc::default(),
        }
    }
}
/// 独立图表组件；CPU/进程工作在计算池，缓存绑定此组件代次
#[derive(composition_host::Component)]
pub struct DiagramRenderer {
    #[input]
    state: RendererState,
}
#[component_interface(namespace = "ui", name = "diagram_renderer", version = 1)]
impl DiagramRenderer {
    /// 校验预算后准备图表，失败通过Reply.failure明确返回并由上层保留源码
    ///
    /// 配额满立即QueueFull；超时/取消通知worker，实际任务退出才释放CPU名额
    pub async fn render(&self, request: Request) -> Result<Reply> {
        if let Err(failure) = backend::validate(&request) {
            return Ok(Reply::failed(&request, failure, "Mermaid请求校验失败"));
        }
        if request.options.source_detail {
            return Ok(checked_reply(&request, source_detail(&request)));
        }
        if let Some(reply) = self.cached(&request) {
            return Ok(reply);
        }
        let Ok(permit) = self.state.active.clone().try_acquire_owned() else {
            return Ok(Reply::failed(
                &request,
                Failure::QueueFull,
                "图表准备队列已满",
            ));
        };
        let work = request.clone();
        let cancel = CancellationToken::new();
        let _cancel_on_drop = cancel.clone().drop_guard();
        // permit跟随计算任务；调用取消/超时不提前释放真正的CPU并发名额
        let task = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            backend::render_cancel(&work, &cancel)
        });
        let timeout =
            std::time::Duration::from_millis(request.options.timeout_ms.into());
        let reply = match tokio::time::timeout(timeout, task).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => {
                Reply::failed(&request, Failure::Backend, "图表任务失败")
            }
            Err(_) => Reply::failed(&request, Failure::Timeout, "图表准备超时"),
        };
        self.remember(&request, &reply);
        Ok(reply)
    }
}
impl DiagramRenderer {
    fn cached(&self, request: &Request) -> Option<Reply> {
        self.state
            .cache
            .lock()
            .expect("diagram cache")
            .iter()
            .find(|(source, options, _)| {
                source == &request.source && options == &request.options
            })
            .map(|(_, _, reply)| {
                let mut reply = reply.clone();
                reply.generation = request.generation;
                reply
            })
    }
    fn remember(&self, request: &Request, reply: &Reply) {
        if reply.failure.is_some() {
            return;
        }
        let mut cache = self.state.cache.lock().expect("diagram cache");
        cache.push((
            request.source.clone(),
            request.options.clone(),
            reply.clone(),
        ));
        // 按UTF-8展开字节和条目双限额；后端身份由此组件代次绑定
        while cache.len() > 16
            || cache.iter().map(entry_bytes).sum::<usize>() > 1_048_576
        {
            cache.remove(0);
        }
    }
}
fn entry_bytes(entry: &(String, Options, Reply)) -> usize {
    512 + entry.0.capacity()
        + entry.2.rows.capacity() * std::mem::size_of::<Row>()
        + entry
            .2
            .rows
            .iter()
            .map(|row| row.text.capacity() + row.group.capacity())
            .sum::<usize>()
}
pub(super) fn source_detail(request: &Request) -> Reply {
    Reply {
        generation: request.generation,
        backend: BACKEND.into(),
        rows: request
            .source
            .lines()
            .map(|text| Row {
                text: text.into(),
                group: "diagram.source".into(),
            })
            .collect(),
        columns: request
            .source
            .lines()
            .map(unicode_width::UnicodeWidthStr::width)
            .max()
            .unwrap_or(0) as u32,
        source_detail: true,
        failure: None,
        diagnostic: "源码详情".into(),
    }
}
/// 返回图表v1接口契约，不授予文件、网络或主题控制权限
pub fn contract() -> Contract {
    DiagramRenderer::contract()
}
/// 宿主可按此契约装入外部renderer；不授予主题控制或文件/网络权限
pub async fn install(
    application: &Application,
    parent: &GuestContext,
) -> Result<()> {
    application
        .install_in::<DiagramRenderer>(
            parent,
            DiagramRendererInputs {
                state: RendererState::bounded(),
            },
        )
        .await?;
    Ok(())
}
