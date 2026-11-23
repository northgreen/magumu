//! 工具展示是独立的只读投影，不参与工具执行、授权或模型结果构造
//! 注册者必须持有宿主签发的只读工具绑定，不能只凭工具名冒充；不向UI授予execute能力
pub mod bindings;
mod defaults;
mod preparation;
mod registration;
use super::document::{Document, NativeBlock};
use composition_compat::{
    ComponentValue, Contract, ExportObject, GuestContext, InterfaceId, Object, ObjectRef,
    TypedEffect, Value, component_interface,
};
use composition_host::Application;
use next_agent::{Error, Result, ToolExecution};
#[cfg(test)]
use std::collections::BTreeMap;
use std::{cell::RefCell, rc::Rc, time::Duration};
use tokio::sync::watch;
/// 工具展示器目录接口，不授予工具execute能力
pub const INTERFACE: &str = "ui.tool_presenters/v2";
#[cfg(test)]
mod contract_tests {
    use super::*;
    use composition_compat::{Method, Shape};
    #[test]
    fn generated_presenter_and_registry_keep_previous_wire_contracts() {
        let presenter_id = id("tool_presenter");
        let mut presenter = Contract {
            interface: presenter_id.clone(),
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "project".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::String,
                },
            )]),
        };
        let mut registry = Contract {
            interface: id("tool_presenters"),
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "register".into(),
                Method {
                    arguments: vec![Shape::String, Shape::Dynamic, Shape::Object(presenter_id)],
                    output: Shape::Null,
                },
            )]),
        };
        presenter.methods.get_mut("project").unwrap().arguments =
            vec![Request::shape(&mut presenter.types)];
        presenter.methods.get_mut("project").unwrap().output =
            Document::shape(&mut presenter.types);
        registry.methods.get_mut("register").unwrap().arguments[0] =
            Registration::shape(&mut registry.types);
        assert_eq!(
            presenter_contract().fingerprint().unwrap(),
            presenter.fingerprint().unwrap()
        );
        assert_eq!(
            contract().fingerprint().unwrap(),
            registry.fingerprint().unwrap()
        );
    }
    #[tokio::test]
    async fn generated_presenter_uses_the_same_readonly_projection_as_the_native_fast_path() {
        let execution = ToolExecution {
            tool_session: None,
            tool_generation: 1,
            approval: None,
            id: "call".into(),
            run: 1,
            agent: 2,
            name: "fs.read".into(),
            arguments: serde_json::json!({"path":"does-not-exist.rs","start_line":51}),
            state: "Completed".into(),
            output: Some(serde_json::json!({"content":"fn main() { let n = 42; }\n"})),
            error: None,
            progress: String::new(),
            started_ms: 1,
            finished_ms: Some(2),
        };
        let request = Request {
            version: 2,
            mode: Mode::Detail,
            content_version: "same-result".into(),
            execution,
        };
        let expected = Document::capture(crate::render::content::Projection {
            blocks: ToolPresenter::blocks(&request.execution, request.mode),
            lines: vec![],
            items: vec![],
            pages: vec![],
        });
        let output = ToolPresenter.project(request).await.unwrap();
        assert_eq!(
            serde_json::to_value(&output).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );
        assert!(!output.tool_blocks().unwrap().is_empty());
    }
}
pub use registration::PresenterRegistryClient as ToolPresenterRegistryClient;
/// 默认展示实现与外部展示器共用同一协议；本地投影仍直接调用blocks，不引入额外RPC
pub struct ToolPresenter;
#[component_interface(namespace = "ui", name = "tool_presenter", version = 2)]
impl ToolPresenter {
    /// 在计算池校验只读请求并构造Document；不读目标文件或重新执行原工具
    ///
    /// 请求版本/内容标识或输出预算无效返回InvalidOperation，原始执行记录不变
    pub async fn project(&self, request: Request) -> composition_compat::Result<Document> {
        tokio::task::spawn_blocking(move || {
            request.validate().map_err(foreign)?;
            let document = Document::capture(crate::render::content::Projection {
                blocks: Self::blocks(&request.execution, request.mode),
                lines: vec![],
                items: vec![],
                pages: vec![],
            });
            document.check_payload().map_err(foreign)?;
            Ok(document)
        })
        .await
        .map_err(foreign)?
    }
}
impl ToolPresenter {
    fn blocks(source: &ToolExecution, mode: Mode) -> Vec<NativeBlock> {
        defaults::project(source, mode == Mode::Detail)
    }
}
#[derive(Clone, Default)]
pub(crate) struct Directory {
    entries: Rc<super::registrations::Registrations<(String, u64), Entry>>,
    bindings: Rc<RefCell<std::collections::BTreeSet<String>>>,
}
impl Directory {
    pub(super) fn revision(&self) -> u64 {
        self.entries.revision()
    }
    fn entry(&self, app: &Application, source: &ToolExecution) -> Option<Entry> {
        if source.tool_session.as_deref() != Some(app.instance_id()) {
            return None;
        }
        self.entries
            .borrow()
            .get(&(source.name.clone(), source.tool_generation))
            .cloned()
    }
}
#[derive(Clone)]
struct Entry {
    owner: composition_core::ActivationOwner,
    tool: composition_core::BindingId,
    handler: Object,
}
impl super::registrations::OwnedRegistration for Entry {
    fn identity(&self) -> composition_core::BindingId {
        self.owner.identity()
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.tool_presenter.registration", version = 2)]
/// 将展示器绑定到宿主签发的原工具代次；名称本身不足以证明来源
pub struct Registration {
    /// 原工具名称
    pub tool: String,
    /// 工具提供者generation，不是展示请求版本
    pub generation: u64,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.tool_presenter.request", version = 2)]
/// 不包含执行能力的工具结果快照
pub struct Request {
    /// 必须为2，与组件major保持一致
    pub version: u32,
    /// 紧凑卡片或完整详情
    pub mode: Mode,
    /// 只读快照的内容标识，不是授权令牌；缓存还必须区分提供者代次和mode
    pub content_version: String,
    /// 原Run/call/session/generation对应的只读执行记录
    pub execution: ToolExecution,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.tool_presenter.mode", version = 2)]
/// 独立缓存的展示模式；失败回退不改变工具终态
pub enum Mode {
    /// 会话内折叠卡片
    Compact,
    /// 详情预览，允许格式化完整RAW记录
    Detail,
}
impl Request {
    /// 校验version=2及非空、最多128字节的内容标识，失败返回Protocol
    pub fn validate(&self) -> Result<()> {
        if self.version != 2 {
            return Err(bridge("未知展示请求版本"));
        }
        if self.content_version.is_empty() || self.content_version.len() > 128 {
            return Err(bridge("展示内容版本无效"));
        }
        Ok(())
    }
}
#[derive(Clone)]
pub(crate) struct View {
    pub source: ToolExecution,
    pub owner: Option<composition_core::BindingId>,
    pub blocks: Option<Vec<NativeBlock>>,
    pub error: Option<String>,
    pub raw: std::sync::Arc<Vec<crate::scene::text::Line<'static>>>,
}
fn id(name: &str) -> InterfaceId {
    InterfaceId {
        namespace: "ui".into(),
        name: name.into(),
        major: 2,
    }
}
/// 只读展示器契约
pub fn presenter_contract() -> Contract {
    ToolPresenter::contract()
}
/// 展示注册目录契约
pub fn contract() -> Contract {
    registration::contract()
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
fn bridge(error: impl std::fmt::Display) -> Error {
    Error::Protocol(format!("工具展示：{error}"))
}
async fn catalog(app: &Application) -> Result<Vec<next_agent::ToolSpec>> {
    let name = next_agent::components::catalog::INTERFACE;
    let scope = app
        .scope_root("ui.presenter-catalog", vec![name.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(name).await.map_err(bridge)?;
        let client =
            next_agent::components::catalog::CatalogServiceClient::new(object, scope.context())
                .map_err(bridge)?;
        client.snapshot().await.map_err(bridge)
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|result| cleanup.map(|_| result))
}
pub(super) fn changed(state: &Rc<RefCell<crate::Ui>>, changes: &watch::Sender<u64>) {
    let mut ui = state.borrow_mut();
    ui.tool_views.clear();
    ui.tool_details.clear();
    ui.tool_cards.borrow_mut().clear();
    ui.history_lines.borrow_mut().clear();
    ui.content_generation = ui.content_generation.wrapping_add(1);
    changes.send_modify(|revision| *revision = revision.wrapping_add(1));
}
pub(super) use registration::install;

/// 异步准备调用展示器，render只消费缓存；失败缓存到输入/提供者变化，避免每帧重试
pub(super) use preparation::prepare;
async fn project(
    app: &Application,
    root: &GuestContext,
    entry: &Entry,
    source: &ToolExecution,
    mode: Mode,
) -> Result<Vec<NativeBlock>> {
    let _pin = entry.owner.pin_live().await.map_err(bridge)?;
    // 原工具退役后不使用仍在目录中的旧展示器，也不重定向到同名新实现
    let status = app.status().await.map_err(bridge)?;
    if status
        .get(entry.tool.fiber)
        .is_none_or(|status| status.epoch != entry.tool.epoch || status.retired)
    {
        return Err(bridge("原工具提供者已退役"));
    }
    let scope = app
        .scope_in(root, "ui.tool-presentation", vec![])
        .await
        .map_err(bridge)?;
    let execution = source.clone();
    let input = tokio::task::spawn_blocking(move || {
        use std::hash::{Hash, Hasher};
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        execution.id.hash(&mut hash);
        execution.run.hash(&mut hash);
        execution.agent.hash(&mut hash);
        execution.name.hash(&mut hash);
        execution.tool_session.hash(&mut hash);
        execution.tool_generation.hash(&mut hash);
        execution.state.hash(&mut hash);
        execution.progress.hash(&mut hash);
        execution.error.is_some().hash(&mut hash);
        execution.approval.is_some().hash(&mut hash);
        execution.output.is_some().hash(&mut hash);
        if let Some(approval) = &execution.approval {
            super::data_tree::hash_protocol(&approval.clone().into_value()?, &mut hash)?;
        }
        if let Some(error) = &execution.error {
            super::data_tree::hash_protocol(&error.clone().into_value()?, &mut hash)?;
        }
        execution.started_ms.hash(&mut hash);
        execution.finished_ms.hash(&mut hash);
        super::data_tree::hash(&execution.arguments, &mut hash);
        if let Some(output) = &execution.output {
            super::data_tree::hash(output, &mut hash);
        }
        Ok::<_, composition_compat::Error>(Request {
            version: 2,
            mode,
            content_version: format!("{:016x}", hash.finish()),
            execution,
        })
    })
    .await
    .map_err(bridge)?
    .map_err(bridge)?;
    let handler =
        ToolPresenterClient::new(entry.handler.clone(), scope.context()).map_err(bridge)?;
    let result = tokio::time::timeout(Duration::from_millis(100), handler.project(input))
        .await
        .map_err(|_| bridge("展示器超过100ms预算"));
    // 超时仅停止等待，Scope Drop请求回收；不能在此无限等待一个坏展示器阻塞所有内容
    let result = result.and_then(|result| result.map_err(bridge));
    let result = match result {
        Ok(document) => tokio::task::spawn_blocking(move || document.tool_blocks())
            .await
            .map_err(bridge)?,
        Err(error) => Err(error),
    };
    drop(scope);
    result
}
