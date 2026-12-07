//! 业务 JSON 与纯数据树之间的无损边界，保持展示快照的名义身份。
use super::{DisplayFailure, ExecutionView};
use composition_compat::{
    ComponentValue, Data, PortableValue, Result, Shape, Value,
};
use std::collections::BTreeMap;

#[derive(ComponentValue, PortableValue)]
#[component_value(name = "ui.execution_view", version = 1)]
struct WireExecutionView {
    tool_session: Option<String>,
    tool_generation: u64,
    approval: Option<Data>,
    id: String,
    run: u64,
    agent: u64,
    name: String,
    arguments: Data,
    state: String,
    output: Option<Data>,
    error: Option<DisplayFailure>,
    progress: String,
    started_ms: u64,
    finished_ms: Option<u64>,
}

impl ComponentValue for ExecutionView {
    fn shape(types: &mut BTreeMap<String, Shape>) -> Shape {
        WireExecutionView::shape(types)
    }

    fn into_value(self) -> Result<Value> {
        WireExecutionView {
            tool_session: self.tool_session,
            tool_generation: self.tool_generation,
            approval: self.approval.map(Data::from_json).transpose()?,
            id: self.id,
            run: self.run,
            agent: self.agent,
            name: self.name,
            arguments: Data::from_json(self.arguments)?,
            state: self.state,
            output: self.output.map(Data::from_json).transpose()?,
            error: self.error,
            progress: self.progress,
            started_ms: self.started_ms,
            finished_ms: self.finished_ms,
        }
        .into_value()
    }

    fn from_value(value: Value) -> Result<Self> {
        let wire = WireExecutionView::from_value(value)?;
        Ok(Self {
            tool_session: wire.tool_session,
            tool_generation: wire.tool_generation,
            approval: wire.approval.map(Data::into_json).transpose()?,
            id: wire.id,
            run: wire.run,
            agent: wire.agent,
            name: wire.name,
            arguments: wire.arguments.into_json()?,
            state: wire.state,
            output: wire.output.map(Data::into_json).transpose()?,
            error: wire.error,
            progress: wire.progress,
            started_ms: wire.started_ms,
            finished_ms: wire.finished_ms,
        })
    }
}

impl PortableValue for ExecutionView {}
