//! 旧业务工具边界到独立提供者的受管调用投影。
mod capabilities;
use crate::{Application, Error, LocalFuture, Result};
use crate::{Tool, ToolContext, ToolOutput, ToolSpec};
pub(crate) use capabilities::{AccountingErrors, session_accounting};
use composition_compat::ExportObject;
use composition_compat::portable::CallContext;
use magumu_tools_provider::capabilities::{ExecutorClient, Invocation};
use magumu_tools_provider::hosting::{Binding, Factory, FactoryClient};
use serde_json::Value;
use std::{cell::RefCell, rc::Rc};
use tokio::sync::Mutex;

pub(crate) fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("工具提供者调用失败：{error}"))
}
pub(crate) fn managed(
    application: &Application,
    context: composition_compat::GuestContext,
) -> CallContext {
    CallContext::local(context.clone(), context, application.executor())
}
pub(crate) async fn factory(
    application: &Application,
) -> Result<(composition_host::Scope, FactoryClient)> {
    let interface = Factory::contract().interface.key();
    let scope = application
        .scope("tools.provider", vec![interface.clone()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(&interface).await.map_err(bridge)?;
        FactoryClient::new(object, managed(application, scope.context()))
            .map_err(bridge)
    }
    .await;
    match result {
        Ok(client) => Ok((scope, client)),
        Err(error) => {
            scope.close().await.map_err(bridge)?;
            Err(error)
        }
    }
}

pub(crate) struct ProviderTool {
    application: Rc<RefCell<Option<Application>>>,
    name: String,
    attachment_root: Option<std::path::PathBuf>,
    binding: Rc<Mutex<Option<Binding>>>,
}
impl ProviderTool {
    pub(super) fn builtin(
        application: Rc<RefCell<Option<Application>>>,
        name: String,
        attachment_root: std::path::PathBuf,
    ) -> Self {
        Self {
            application,
            name,
            attachment_root: Some(attachment_root),
            binding: Rc::default(),
        }
    }
    pub(crate) fn prepared(application: Application, binding: Binding) -> Self {
        Self {
            application: Rc::new(RefCell::new(Some(application))),
            name: binding.spec.name.clone(),
            attachment_root: None,
            binding: Rc::new(Mutex::new(Some(binding))),
        }
    }
    fn application(&self) -> Result<Application> {
        self.application.borrow().clone().ok_or_else(|| {
            Error::Configuration("工具客户端尚未绑定宿主".into())
        })
    }
}
impl Tool for ProviderTool {
    fn prepare(&self, _context: ToolContext) -> LocalFuture<Result<()>> {
        let application = self.application();
        let binding = self.binding.clone();
        let name = self.name.clone();
        let attachment_root = self.attachment_root.clone();
        Box::pin(async move {
            let application = application?;
            let mut binding = binding.lock().await;
            if binding.is_some() {
                return Ok(());
            }
            let (scope, factory) = factory(&application).await?;
            let root = attachment_root.ok_or_else(|| {
                Error::Configuration("内置工具缺少附件根声明".into())
            })?;
            let result = factory
                .builtin(name, root.into())
                .await
                .map_err(bridge)
                .and_then(|result| result.map_err(Into::into));
            let closed = scope.close().await.map_err(bridge);
            *binding = Some(result.and_then(|value| closed.map(|_| value))?);
            Ok(())
        })
    }
    fn execute(
        &self,
        context: ToolContext,
        args: Value,
    ) -> LocalFuture<Result<Value>> {
        let operation = self.execute_content(context, args);
        Box::pin(async move { operation.await.map(|output| output.value) })
    }
    fn execute_content(
        &self,
        context: ToolContext,
        args: Value,
    ) -> LocalFuture<Result<ToolOutput>> {
        let application = self.application();
        let binding = self.binding.clone();
        Box::pin(async move {
            let application = application?;
            let target = binding.lock().await.clone().ok_or_else(|| {
                Error::Protocol("工具提供者尚未完成准备".into())
            })?;
            execute(&application, target, context, args).await
        })
    }
}

/// 准备结果须与Actor即将提交的声明一致，generation分别由两个目录签发。
pub(crate) fn matches_spec(binding: &Binding, spec: &ToolSpec) -> bool {
    let mut expected = spec.clone();
    expected.generation = binding.spec.generation;
    expected == binding.spec
}

pub(crate) async fn execute(
    application: &Application,
    binding: Binding,
    context: ToolContext,
    args: Value,
) -> Result<ToolOutput> {
    let caller = composition_compat::active_context()
        .ok_or_else(|| Error::Protocol("工具执行需要受管调用上下文".into()))?;
    let managed = managed(application, caller);
    let invocation = invocation(&binding, &context, args)?;
    let failures = AccountingErrors::default();
    let capabilities = capabilities::publish(
        application,
        &managed,
        &context,
        &invocation,
        failures.clone(),
    )?;
    let result = ExecutorClient::new(binding.executor.object, managed)
        .map_err(bridge)?
        .execute(invocation, capabilities)
        .await
        .map_err(bridge)?
        .map_err(Error::from);
    if let Some(error) = failures.borrow_mut().take() {
        return Err(error);
    }
    let output = result?;
    let value = output.value.into_json().map_err(bridge)?;
    let content = output
        .content
        .into_iter()
        .map(|block| match block {
            magumu_agent::content::ContentBlock::Text(text) => {
                Ok(crate::ContentBlock::Text { text })
            }
            magumu_agent::content::ContentBlock::Image(image) => {
                Ok(crate::ContentBlock::Image {
                    image: image.into(),
                })
            }
            magumu_agent::content::ContentBlock::Reasoning(_)
            | magumu_agent::content::ContentBlock::Data(_) => {
                Err(Error::Protocol("工具内容包含旧接口无法表达的块".into()))
            }
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(ToolOutput { value, content })
}
fn invocation(
    binding: &Binding,
    context: &ToolContext,
    args: Value,
) -> Result<Invocation> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let sequence = NEXT
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
            id.checked_add(1)
        })
        .map_err(|_| Error::Protocol("工具调用身份耗尽".into()))?;
    Ok(Invocation {
        execution: magumu_agent::ExecutionId(context.run.to_string()),
        invocation: magumu_agent::InvocationId(sequence.to_string()),
        name: binding.spec.name.clone(),
        generation: binding.spec.generation,
        arguments: composition_compat::Data::from_json(args).map_err(bridge)?,
    })
}
