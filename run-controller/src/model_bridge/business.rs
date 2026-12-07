//! 统一模型事件与内置Chat Completions传输实现
//!
//! HTTP块不是SSE帧；需累计跨块UTF-8与工具参数，终态确认前不发布可执行调用。
//! 连接、响应头和读取空闲分别限时，不以请求总时限截断持续输出；日志不保存正文或密钥
use super::token_estimate;
use crate::{Error, Message, Result, ToolCall, ToolSpec};
use serde_json::json;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    future::Future,
    pin::Pin,
    rc::Rc,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// LocalSet 上运行的有所有权 future；可包含 Rc，不要求 Send
pub type LocalFuture<T> = Pin<Box<dyn Future<Output = T> + 'static>>;
/// 计数输入保留结构；只在原生 tokenizer 边缘构造待计数字符串。
/// 这里的 JSON 是供应商请求的估算表示，不是组件传输封包。
#[derive(Clone)]
pub enum TokenInput {
    /// 原始文本计数
    Text(String),
    /// 保留角色和调用结构的消息计数
    Messages(Vec<Message>),
    /// 工具定义计数
    Tools(Vec<ToolSpec>),
    /// 同一冻结请求，供校准前缀与费用准入共用。
    Request {
        /// 冻结请求中的消息序列。
        messages: Vec<Message>,
        /// 冻结请求中的工具定义。
        tools: Vec<ToolSpec>,
    },
}
pub use magumu_session_api::{
    ModelEvent, ModelFinish, ModelRequest, StopReason,
};
/// 本地异步模型能力；生产消费者通过组件客户端共享请求配额
pub trait Model {
    /// 对冻结 request 发布有界 events，取消须停止真实请求并收尾资源
    ///
    /// 返回 Ok 不替代事件终态；通道关闭/取消及传输错误必须明确传播
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>>;
    /// 固定 Unicode 标量公式；资源字节限制由各自边界保留。
    fn tokens(&self, text: &str) -> usize {
        token_estimate::text_tokens(text)
    }
    /// 冻结实际输入字段；宿主元数据与图片载荷排除在文本之外。
    fn token_input(&self, input: &TokenInput) -> Result<token_estimate::Input> {
        token_estimate::Input::portable(input)
    }
    /// 同步物化与摘要分片使用同一结构化基础公式。
    fn input_tokens(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
    ) -> Result<usize> {
        Ok(self
            .token_input(&TokenInput::Request {
                messages: messages.to_vec(),
                tools: tools.to_vec(),
            })?
            .base)
    }
    /// 生产客户端可沿 core 异步查询校准值；纯本地模型沿用同步基础。
    fn estimate(&self, input: TokenInput) -> LocalFuture<Result<usize>> {
        let result = self.token_input(&input).map(|input| input.base);
        Box::pin(async move { result })
    }
}
/// 纯本地演示模型，不访问网络或真实配置
#[derive(Default)]
pub struct DemoModel;
impl Model for DemoModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        Box::pin(async move {
            let last = request
                .messages
                .iter()
                .rev()
                .find(|message| {
                    !message.content.starts_with("Runtime context (")
                })
                .cloned()
                .unwrap_or_else(|| Message::text("user", ""));
            if last.role == "user"
                && request.tools.iter().any(|t| t.name == "fs.list")
            {
                events
                    .send(ModelEvent::Call(ToolCall {
                        id: "demo-list".into(),
                        name: "fs.list".into(),
                        arguments: json!({"path":"."}),
                    }))
                    .await
                    .map_err(|_| Error::Cancelled)?;
            } else {
                let text = if last.role == "tool" {
                    format!(
                        "Demo completed. Observed tool result: {}\nConfigure an HTTP model for real reasoning.",
                        last.content
                    )
                } else {
                    format!("Demo response: {}", last.content)
                };
                for part in text.split_inclusive(' ') {
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(Error::Cancelled),
                        _ = tokio::time::sleep(
                            std::time::Duration::from_millis(12)
                        ) => {}
                    }
                    events
                        .send(ModelEvent::Text(part.into()))
                        .await
                        .map_err(|_| Error::Cancelled)?;
                }
            }
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)?;
            Ok(())
        })
    }
}
/// 本地确定性事件脚本，不发网络；队列耗尽后返回简单完成回复
pub struct ScriptedModel(
    /// 按请求顺序消费的事件批次或错误
    pub RefCell<VecDeque<Result<Vec<ModelEvent>>>>,
);
impl Model for ScriptedModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let next = self.0.borrow_mut().pop_front().unwrap_or_else(|| {
            Ok(vec![ModelEvent::Text("done".into()), ModelEvent::Finished])
        });
        Box::pin(async move {
            for event in next? {
                tokio::select! {
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                    result = events.send(event) => {
                        result.map_err(|_| Error::Cancelled)?;
                    }
                }
            }
            Ok(())
        })
    }
}
/// 模型别名到本地能力句柄的集合；生产句柄应复用应用组件配额
pub type Models = BTreeMap<String, Rc<dyn Model>>;
