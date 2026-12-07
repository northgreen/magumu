//! 上下文所需的受管模型能力；宿主适配器保留 core 调用链。
use crate::{Error, Message, ModelRequest, Result, ToolCall, ToolSpec};
use magumu_model::calculation::Snapshot;
use std::{future::Future, pin::Pin};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// LocalSet 中的拥有型任务。
pub type LocalFuture<T> = Pin<Box<dyn Future<Output = T> + 'static>>;

/// 摘要消费的有界模型流；宿主负责供应商终态的明确错误映射。
pub enum SummaryEvent {
    /// 摘要正文增量。
    Text(String),
    /// 模型尝试调用工具，摘要算法会拒绝该结果。
    Call(ToolCall),
    /// 兼容已确认的成功终态。
    Finished,
    /// 完整终态；包含截断、过滤和取消等明确失败。
    End(Result<()>),
}

/// 冻结计数输入；保留消息和工具的结构。
#[derive(Clone)]
pub enum TokenInput {
    /// 文本片段。
    Text(String),
    /// 消息序列。
    Messages(Vec<Message>),
    /// 已过滤的工具声明。
    Tools(Vec<ToolSpec>),
    /// 完整输入。
    Request {
        /// 模型可见消息。
        messages: Vec<Message>,
        /// 模型可见工具。
        tools: Vec<ToolSpec>,
    },
}

/// 计数与摘要生成能力，生产实现由宿主绑定受管模型服务。
///
/// `token_input` 应使用模型领域的中立计数投影；`estimate` 和
/// `generate` 应沿原 core 作用域与实时授权执行。
pub trait ContextModel {
    /// 冻结模型中立计数快照，保留图片及供应商续写字段。
    fn token_input(&self, input: &TokenInput) -> Result<Snapshot> {
        crate::counting::snapshot(input)
    }

    /// 与模型领域共用固定文本公式。
    fn tokens(&self, text: &str) -> usize {
        magumu_model::calculation::text_tokens(text)
    }

    /// 同步物化使用基础结构计数。
    fn input_tokens(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
    ) -> Result<usize> {
        self.token_input(&TokenInput::Request {
            messages: messages.to_vec(),
            tools: tools.to_vec(),
        })
        .map(|snapshot| snapshot.base())
    }

    /// 默认离线估算；生产适配器覆盖为 core 校准查询。
    fn estimate(&self, input: TokenInput) -> LocalFuture<Result<usize>> {
        let result = self.token_input(&input).map(|snapshot| snapshot.base());
        Box::pin(async move { result })
    }

    /// 摘要生成通过宿主受管能力执行。
    fn generate(
        &self,
        _request: ModelRequest,
        _events: mpsc::Sender<SummaryEvent>,
        _cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        Box::pin(async {
            Err(Error::Protocol("计数能力未提供摘要生成".into()))
        })
    }
}
