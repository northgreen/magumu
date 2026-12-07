//! LSP业务目录投影；服务器、协议和进程由工具提供者拥有。
#[cfg(test)]
mod followup_tests;
mod state;
#[cfg(test)]
mod tests;
use crate::tools::provider;
use crate::{Error, LocalFuture, Result, Tool, ToolContext, Tools};
pub(crate) use magumu_tools_provider::lsp::Failure;
pub use magumu_tools_provider::lsp::{Server, Settings};
use serde_json::Value;
use state::State;
use std::rc::Rc;

/// app先关闭此所有者，再关闭共享Application。
pub struct Runtime {
    registrations: Vec<crate::Registration>,
    state: Rc<State>,
}
impl Runtime {
    /// 标记 owner 退役并撤销工具登记，随后等待会话清理与长期作用域关闭。
    /// 宿主应先完成此关闭，再关闭共享 Application。
    pub async fn close(mut self) -> Result<()> {
        self.state.retired.set(true);
        self.registrations.clear();
        self.state.close().await
    }
}
/// 仅登记声明；服务器保持按需启动，空配置保持零进程。
pub fn install(
    application: &crate::Application,
    tools: &Tools,
    settings: Settings,
    trusted: bool,
) -> Result<Runtime> {
    settings.validate()?;
    if !trusted && !settings.servers.is_empty() {
        return Err(Error::PermissionDenied(
            "LSP requires project trust".into(),
        ));
    }
    tools.attach(application.clone())?;
    let enabled = !settings.servers.is_empty();
    let state = Rc::new(State::new(application.clone(), settings, trusted));
    let mut runtime = Runtime {
        registrations: vec![],
        state,
    };
    if !enabled {
        return Ok(runtime);
    }
    for spec in magumu_tools_provider::builtin::lsp_specs() {
        let name = spec.name.clone();
        runtime.registrations.push(tools.register(
            spec,
            LspTool {
                name,
                state: runtime.state.clone(),
            },
        )?);
    }
    Ok(runtime)
}
struct LspTool {
    name: String,
    state: Rc<State>,
}
impl Tool for LspTool {
    fn prepare(&self, context: ToolContext) -> LocalFuture<Result<()>> {
        let state = self.state.clone();
        let name = self.name.clone();
        let _ = context.progress.try_send(format!("LSP {name}: waiting"));
        Box::pin(
            async move { state.binding(&name, context.run).await.map(|_| ()) },
        )
    }
    fn execute(
        &self,
        context: ToolContext,
        args: Value,
    ) -> LocalFuture<Result<Value>> {
        let state = self.state.clone();
        let name = self.name.clone();
        Box::pin(async move {
            let target = state.binding(&name, context.run).await?;
            let result =
                provider::execute(&state.application, target, context, args)
                    .await
                    .map(|output| output.value);
            state.result(result)
        })
    }
}
