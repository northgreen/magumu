//! 配额属于宿主，不属于实现语言；生成和压缩在同一个模型槽中排队
use crate::*;
use composition_compat::{Contract, Effect, InterfaceId, Method, Object, Shape, Value as Wire};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, sync::Arc};
pub const INTERFACE: &str = "agent.model_budget/v1";
fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "agent".into(),
            name: "model_budget".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "acquire".into(),
            Method {
                arguments: vec![Shape::String, Shape::Object(super::model::observer_id())],
                output: Shape::String,
            },
        )]),
    }
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
pub(crate) async fn install(application: &Application, limit: usize) -> Result<()> {
    let slots = Rc::new(RefCell::new(
        BTreeMap::<String, Arc<tokio::sync::Semaphore>>::new(),
    ));
    application.provide(contract(),move|owner,executor|{let slots=slots.clone();Box::pin(async move{
        Object::export(&executor,owner,contract(),move|context,_,mut args|{let slots=slots.clone();Box::pin(async move{
            let Wire::String(alias)=args.remove(0)else{unreachable!()};let Wire::Object(observer)=args.remove(0)else{unreachable!()};if alias.is_empty()||alias.len()>256{return Err(foreign("无效模型配额身份"));}
            let semaphore=slots.borrow_mut().entry(alias).or_insert_with(||Arc::new(tokio::sync::Semaphore::new(limit))).clone();let permit=tokio::select!{biased;_=observer.invoke(&context,"cancelled",vec![])=>Err(Error::Cancelled),permit=semaphore.acquire_owned()=>permit.map_err(|_|Error::Interrupted)};
            match permit{Ok(permit)=>Ok(Effect::new(Wire::String(serde_json::to_string(&Ok::<_,Error>(())).map_err(foreign)?),Box::new(move|_|Box::pin(async move{drop(permit);Ok(())})))),Err(error)=>Ok(Effect::read(Wire::String(serde_json::to_string(&Err::<(),_>(error)).map_err(foreign)?)))}
        })})
    })}).await.map_err(|error|Error::Protocol(format!("模型配额组件：{error}")))?;
    Ok(())
}
