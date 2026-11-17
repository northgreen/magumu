use composition_compat::{ComponentValue,component_interface,Result};
use composition_native::sdk::Module;
use std::rc::Rc;

#[derive(ComponentValue)]
pub struct Message{pub text:String,pub sequence:u64}
struct Greeter;
#[component_interface(namespace="demo",name="greeter",version=1)]
impl Greeter{
    pub async fn greet(&self,input:Message)->Result<Message>{Ok(Message{text:format!("原生组件：{}",input.text),sequence:input.sequence})}
}
fn module()->Module{Module::from_export(Rc::new(Greeter))}
composition_native::export_module!(module);
