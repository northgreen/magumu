//! 真实Manager/PTY的轻量原生装配；输入直接成为可观测组件名称
use composition_compat::portable::{
    CallEffect,
    assembly::{PortableAssembly, PreparedComponent},
};
use composition_compat::{ExportObject, Value, component_interface};
use std::rc::Rc;

/// 将冻结实例输入保存为只读值的完整装配服务
pub struct RuntimePanel(String);
#[component_interface(
    namespace = "runtime",
    name = "measurement",
    version = 1,
    portable
)]
impl RuntimePanel {
    /// 返回工厂冻结的实例输入
    pub fn label(&self) -> composition_compat::Result<String> {
        Ok(self.0.clone())
    }
}
impl PortableAssembly for RuntimePanel {
    type Inputs = String;
    fn prepare_portable(
        label: String,
    ) -> composition_compat::Result<PreparedComponent> {
        PreparedComponent::new(
            label.clone(),
            vec![Self::contract()],
            vec![],
            vec![],
            move |context, _| {
                let label = label.clone();
                Box::pin(async move {
                    let object =
                        context.publish(Rc::new(RuntimePanel(label)))?;
                    Ok(CallEffect::read(Value::List(vec![object.into_value()])))
                })
            },
        )
    }
}
