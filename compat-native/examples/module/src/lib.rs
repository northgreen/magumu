//! 自动导出的纯数据原生模块示例；工厂无副作用，不接受宿主 Context 或能力
use composition_compat::{ComponentValue, Result, component_interface};
use composition_native::sdk::Module;
use std::rc::Rc;

#[derive(ComponentValue)]
/// 问候请求与响应，名义身份及完整 u64 序号跨 ABI 保留
pub struct Message {
    /// 请求文本，响应加上固定问候前缀
    pub text: String,
    /// 调用者提供的序号，原样返回
    pub sequence: u64,
}
struct Greeter;
#[component_interface(namespace = "demo", name = "greeter", version = 1)]
impl Greeter {
    /// 为文本加前缀并保留序号；不分配宿主资源，不产生逆操作
    pub async fn greet(&self, input: Message) -> Result<Message> {
        Ok(Message {
            text: format!("原生组件：{}", input.text),
            sequence: input.sequence,
        })
    }
}
fn module() -> Module {
    Module::from_export(Rc::new(Greeter))
}
composition_native::export_module!(module);
