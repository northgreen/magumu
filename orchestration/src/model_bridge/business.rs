//! 统一模型事件与内置Chat Completions传输实现
//!
//! HTTP块不是SSE帧；需累计跨块UTF-8与工具参数，终态确认前不发布可执行调用。
//! 连接、响应头和读取空闲分别限时，不以请求总时限截断持续输出；日志不保存正文或密钥
use super::{ModelReplay, token_estimate};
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
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
/// 已构造的请求输入；调用方在Provider层解析模型默认值，适配器只编码最终输出上限
pub struct ModelRequest {
    /// 显式网络关联，穿过core调度及spawn边界；不编码进供应商JSON。
    #[serde(default)]
    pub audit: Option<crate::network_audit::Correlation>,
    /// 当前用途的显式推理覆盖；None继承模型参数，不改变工具权限。
    #[serde(default)]
    pub thinking: Option<magumu_knowledge::Thinking>,
    /// 持久会话缓存身份；None 不发送会话键。最终按 Provider/模型再次隔离。
    #[serde(default)]
    pub cache_key: Option<String>,
    /// 已完成权限过滤和预算投影的消息
    pub messages: Vec<Message>,
    /// 本次模型可见工具定义，不替代执行时授权
    pub tools: Vec<ToolSpec>,
    /// 最终请求上限；None表示没有可用的能力声明或显式上限，协议层可省略该参数
    pub output_limit: Option<usize>,
}
/// 模型流事实；Call 只在完整终态确认后才可执行
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum ModelEvent {
    /// 原 Adapter 有界续写状态，不能混入普通正文或诊断日志
    Replay(ModelReplay),
    /// 供应商报告的绝对用量快照，包含缓存分项；重复快照不应重复累加。
    UsageDetails(crate::ModelUsage),
    /// 正文增量，可在后续异常终态时保留
    Text(String),
    /// 已解析的工具调用
    Call(ToolCall),
    /// 供应商报告的实际用量
    Usage {
        /// 输入 token
        input: u64,
        /// 输出 token
        output: u64,
    },
    /// 无终态元数据的完成信号，按有无调用归一为 Stop/ToolUse
    Finished,
    /// 终态元数据；Finished保留给已有组件，消费者将其归一为Stop或ToolUse
    End(ModelFinish),
}
/// 可检查的供应商终止分类，异常分类禁止执行已收到的工具调用
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// 正常文本完成
    Stop,
    /// 达到输出上限，正文不完整
    Length,
    /// 正常交付工具批次
    ToolUse,
    /// 内容过滤导致提前结束
    ContentFilter,
    /// 供应商或协议异常终止
    Error,
    /// 已取消
    Aborted,
}
/// 供应商终态及有界原始原因；原始原因不写入诊断日志
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelFinish {
    /// 归一化终态分类
    pub reason: StopReason,
    /// 有限长度的供应商原因原文
    #[serde(default)]
    pub raw_reason: Option<String>,
}
impl ModelFinish {
    /// 正常 Stop/ToolUse 返回 None，Aborted 返回 Cancelled，其余为 ModelIncomplete
    pub fn error(&self) -> Option<Error> {
        match self.reason {
            StopReason::Stop | StopReason::ToolUse => None,
            StopReason::Aborted => Some(Error::Cancelled),
            _ => Some(Error::ModelIncomplete {
                reason: match self.reason {
                    StopReason::Length => "length：达到输出长度上限",
                    StopReason::ContentFilter => {
                        "content_filter：服务端内容过滤"
                    }
                    _ => "error：供应商异常结束",
                }
                .into(),
            }),
        }
    }
}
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
pub(super) fn wire_name(name: &str) -> String {
    // Hex encoding is collision-free and conforms to provider function names.
    format!(
        "t_{}",
        name.bytes().map(|b| format!("{b:02x}")).collect::<String>()
    )
}
/// 模型别名到本地能力句柄的集合；生产句柄应复用应用组件配额
pub type Models = BTreeMap<String, Rc<dyn Model>>;
