//! 可独立部署的 Greeter 根和 Echo 子图；重用原组件的完整声明与工厂
use crate::{Echo, EchoInputs, Greeter, GreeterInputs};
use composition_compat::{
    ComponentValue, Result,
    portable::assembly::{PortableAssembly, PreparedComponent},
};

/// 双组件部署的纯数据输入；子图依赖由宿主解析，不在模块中另建目录
#[derive(Clone, ComponentValue)]
#[component_value(name = "dual.deployment.inputs", version = 1)]
pub struct DeploymentInputs {
    /// 根 Greeter 的输入
    pub greeter: GreeterInputs,
    /// 子组件 Echo 的输入；greeter_name 通常为 greeter
    pub echo: EchoInputs,
}

/// 完整可独立安装的两组件产品；唯一业务实现仍是 Echo 和 Greeter
///
/// 这个装配入口只组合已有工厂，不执行它们，也不重复声明任何接口或依赖
/// Greeter 为根，Echo/Audit 为其子组件，Child 为可选孙组件
pub struct Deployment;
impl PortableAssembly for Deployment {
    type Inputs = DeploymentInputs;

    fn prepare_portable(inputs: Self::Inputs) -> Result<PreparedComponent> {
        let greeter = Greeter::prepare_portable(inputs.greeter.clone())?;
        let echo = Echo::prepare_portable(inputs.echo.clone())?;
        let definition = greeter.definition();
        PreparedComponent::new(
            inputs,
            definition.provides.clone(),
            definition.requires.clone(),
            vec![echo],
            move |context, dependencies| {
                let greeter = greeter.clone();
                Box::pin(async move {
                    greeter.activate(context, dependencies).await
                })
            },
        )
    }
}
