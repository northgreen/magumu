//! 旧展示协议的外围边界；业务记录及错误的唯一所有者仍为 orchestration。
use composition_compat::{ComponentValue, PortableValue, Shape, Value};
use magumu_orchestration::{Error, Result, ToolExecution};
use magumu_tool_presenter::{DisplayFailure, ExecutionView};
pub use magumu_tool_presenter::{Mode, Registration};
use std::collections::BTreeMap;

/// 原 v2 请求原样保留，绝不以中立 DTO 冒用旧记录身份。
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// 必须为 2。
    pub version: u32,
    /// 紧凑卡片或完整详情。
    pub mode: Mode,
    /// 宿主计算的内容缓存键。
    pub content_version: String,
    /// 原业务记录及其原始名义协议。
    pub execution: ToolExecution,
}

// 旧名义合同只接收冻结记录，Rust调用者继续持有当前业务原文。
#[derive(ComponentValue, PortableValue)]
#[component_value(name = "ui.tool_presenter.request", version = 2)]
struct WireRequest {
    version: u32,
    mode: Mode,
    content_version: String,
    execution: magumu_orchestration::ToolExecution1,
}

impl ComponentValue for Request {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        WireRequest::shape(types)
    }

    fn into_value(self) -> composition_compat::Result<Value> {
        WireRequest {
            version: self.version,
            mode: self.mode,
            content_version: self.content_version,
            execution: self.execution.try_into().map_err(|error: Error| {
                composition_compat::Error::InvalidOperation(error.to_string())
            })?,
        }
        .into_value()
    }

    fn from_value(value: Value) -> composition_compat::Result<Self> {
        let wire = WireRequest::from_value(value)?;
        Ok(Self {
            version: wire.version,
            mode: wire.mode,
            content_version: wire.content_version,
            execution: wire.execution.into(),
        })
    }
}

impl PortableValue for Request {
    fn __check_portable_fields() {
        fn check<T: PortableValue>() {}
        check::<WireRequest>();
    }
}

impl Request {
    /// 保持旧版本及缓存键校验和业务错误分类。
    pub fn validate(&self) -> Result<()> {
        if self.version != 2 {
            return Err(Error::Protocol("工具展示：未知展示请求版本".into()));
        }
        if self.content_version.is_empty() || self.content_version.len() > 128 {
            return Err(Error::Protocol("工具展示：展示内容版本无效".into()));
        }
        Ok(())
    }

    /// 校验旧 wire 后转成独立身份的展示请求。
    pub fn presentation(&self) -> Result<magumu_tool_presenter::Request> {
        self.validate()?;
        Ok(magumu_tool_presenter::Request {
            version: 1,
            mode: self.mode,
            content_version: self.content_version.clone(),
            execution: execution_view(&self.execution)?,
        })
    }
}

/// 纯投影；保留参数、结果、时间及原工具绑定，绝无重新执行或文件读取。
pub fn execution_view(source: &ToolExecution) -> Result<ExecutionView> {
    let approval = source
        .approval
        .as_ref()
        .map(serde_json::to_value)
        .transpose()
        .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(ExecutionView {
        tool_session: source.tool_session.clone(),
        tool_generation: source.tool_generation,
        approval,
        id: source.id.clone(),
        run: source.run,
        agent: source.agent,
        name: source.name.clone(),
        arguments: source.arguments.clone(),
        state: source.state.clone(),
        output: source.output.clone(),
        error: source.error.as_ref().map(|error| DisplayFailure {
            kind: error.kind().into(),
            message: error.to_string(),
        }),
        progress: source.progress.clone(),
        started_ms: source.started_ms,
        finished_ms: source.finished_ms,
    })
}
