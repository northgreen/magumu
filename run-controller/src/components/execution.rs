//! 完整 Agent 执行边界；远端工具循环不属于 Model.generate。
use crate::*;
use composition_compat::{
    ComponentValue, Data, GuestContext, ObjectRef, component_interface,
};
use std::{collections::BTreeMap, rc::Rc};

/// 应用装配的完整执行提供者目录，受管调用仍属于真实 Run。
pub const INTERFACE: &str = "agent.execution/v2";

/// 一次真实执行的冻结输入，guidance仅是显式宿主用户层说明。
#[derive(Clone, Debug, ComponentValue, composition_compat::PortableValue)]
#[component_value(name = "agent.external_input", version = 1)]
pub struct Input {
    /// 外部提供者键。
    pub backend: String,
    /// 稳定 Agent 身份。
    pub agent: Id,
    /// 本次任务。
    pub task: Id,
    /// 本次尝试。
    pub run: Id,
    /// 取消/交接后失效的执行租约。
    pub lease: u64,
    /// 已规范化的可信工作区。
    pub workspace: crate::protocol::PathValue,
    /// 用户正文。
    pub prompt: String,
    /// 本Agent先前会话原文，作为用户层历史数据交给新外部会话。
    pub history: Vec<Message>,
    /// 显式用户附件。
    pub blocks: Vec<ContentBlock>,
    /// 不能替换外部Agent的system，仅作为用户层host guidance。
    pub guidance: String,
}

/// 远端报告事实；从不作为本地工具执行证明。
#[derive(Clone, Debug, ComponentValue, composition_compat::PortableValue)]
#[component_value(name = "agent.remote_report", version = 1)]
pub struct Report {
    /// 外部调用ID，与Run组合定位。
    pub id: String,
    /// 仅作展示标题。
    pub title: String,
    /// 远端原始状态。
    pub status: String,
    /// 远端原始输入数据。
    pub input: Data,
    /// 远端原始输出数据。
    pub output: Data,
}

/// 可替换的完整Agent提供者；实现必须排空连接和回调后返回。
pub trait AgentProvider {
    /// 使用同一Run的观察/授权能力；禁止把此入口注册成模型。
    fn execute(
        &self,
        context: GuestContext,
        input: Input,
        observer: ObjectRef<super::execution_observer::Observer>,
    ) -> LocalFuture<Result<()>>;
}

/// 组件门面持有实现目录，提供者名称与模型别名独立。
#[derive(composition_host::Component)]
pub struct Execution {
    #[inject]
    _resources: crate::resources::ResourceBudgetClient,
    #[input]
    providers: BTreeMap<String, Rc<dyn AgentProvider>>,
}

#[component_interface(namespace = "agent", name = "execution", version = 2)]
impl Execution {
    /// 调用目标完整Agent；所有权来自调用者真实Run作用域。
    pub async fn execute(
        &self,
        context: GuestContext,
        input: Input,
        observer: ObjectRef<super::execution_observer::Observer>,
    ) -> composition_compat::Result<Result<()>> {
        let Some(provider) = self.providers.get(&input.backend) else {
            return Ok(Err(Error::Configuration("未知外部执行提供者".into())));
        };
        Ok(provider.execute(context, input, observer).await)
    }
}

/// 将独立提供者安装到当前组合根；不创建第二协调器。
pub async fn install(
    application: &Application,
    providers: BTreeMap<String, Rc<dyn AgentProvider>>,
) -> Result<()> {
    application
        .install::<Execution>(ExecutionInputs { providers })
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(())
}
