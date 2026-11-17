//! 工作区路径与互斥的应用级权威，所有工具共享同一锁实例
use crate::*;
use composition_compat::{
    Contract, Effect, GuestContext, InterfaceId, Method, Object, Shape, Value as Wire,
};
use std::{cell::RefCell, collections::BTreeMap, path::PathBuf, rc::Rc, sync::Arc};
use tokio::sync::Mutex;
pub const INTERFACE: &str = "agent.workspace/v1";
pub fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "agent".into(),
            name: "workspace".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "acquire".into(),
                Method {
                    arguments: vec![Shape::String, Shape::Object(super::control::identity())],
                    output: Shape::String,
                },
            ),
            (
                "resolve".into(),
                Method {
                    arguments: vec![Shape::String, Shape::String, Shape::Bool],
                    output: Shape::String,
                },
            ),
            (
                "create".into(),
                Method {
                    arguments: vec![Shape::String, Shape::String],
                    output: Shape::String,
                },
            ),
        ]),
    }
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("工作区组件调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
pub(crate) async fn install(application: &Application) -> Result<()> {
    if let Ok(previous) = application.interfaces().describe(INTERFACE) {
        if previous.fingerprint().map_err(bridge)? != contract().fingerprint().map_err(bridge)? {
            return Err(Error::Configuration("工作区契约不匹配".into()));
        }
        return Ok(());
    }
    let locks = Rc::new(RefCell::new(BTreeMap::<PathBuf, Arc<Mutex<()>>>::new()));
    application.provide(contract(),move|owner,executor|{let locks=locks.clone();Box::pin(async move{Object::export(&executor,owner,contract(),move|context,method,mut args|{let locks=locks.clone();Box::pin(async move{
        let Wire::String(root)=args.remove(0)else{unreachable!()};
        match method.as_str(){
            "acquire"=>{let Wire::Object(control)=args.remove(0)else{unreachable!()};let root=match workspace_root(std::path::Path::new(&root)){Ok(root)=>root,Err(error)=>return Ok(Effect::read(Wire::String(serde_json::to_string(&Err::<(),_>(error)).map_err(foreign)?)))};
                let lock=locks.borrow_mut().entry(root).or_default().clone();let guard=tokio::select!{biased;_=control.invoke(&context,"wait",vec![])=>{return Ok(Effect::read(Wire::String(serde_json::to_string(&Err::<(),_>(Error::Cancelled)).map_err(foreign)?)));},guard=lock.lock_owned()=>guard};
                Ok(Effect::new(Wire::String("{\"Ok\":null}".into()),Box::new(move|_|Box::pin(async move{drop(guard);Ok(())}))))
            },
            "resolve"=>{let Wire::String(path)=args.remove(0)else{unreachable!()};let Wire::Bool(writing)=args.remove(0)else{unreachable!()};let output=resolve(std::path::Path::new(&root),&path,writing);Ok(Effect::read(Wire::String(serde_json::to_string(&output).map_err(foreign)?)))},
            "create"=>{let Wire::String(destination)=args.remove(0)else{unreachable!()};let output=async{let root=workspace_root(std::path::Path::new(&root))?;create_worktree(&root,std::path::Path::new(&destination)).await}.await;Ok(Effect::read(Wire::String(serde_json::to_string(&output).map_err(foreign)?)))},
            _=>Err(composition_compat::Error::UnknownMethod(method)),
        }
    })})})}).await.map_err(bridge)?;
    Ok(())
}
pub(crate) async fn resolve_tool(
    context: &ToolContext,
    path: String,
    writing: bool,
) -> Result<PathBuf> {
    let scope = super::tool::current_scope()
        .ok_or_else(|| Error::Protocol("文件工具缺少调用作用域".into()))?;
    let object = scope.require_object(INTERFACE).await.map_err(bridge)?;
    let Wire::String(output) = object
        .invoke(
            &scope,
            "resolve",
            vec![
                Wire::String(context.workspace.to_string_lossy().into_owned()),
                Wire::String(path),
                Wire::Bool(writing),
            ],
        )
        .await
        .map_err(bridge)?
    else {
        return Err(Error::Protocol("工作区路径返回错误类型".into()));
    };
    serde_json::from_str::<Result<PathBuf>>(&output).map_err(Error::from)?
}
pub(crate) async fn acquire(context: &GuestContext, root: PathBuf, control: Object) -> Result<()> {
    let object = context.require_object(INTERFACE).await.map_err(bridge)?;
    let Wire::String(output) = object
        .invoke(
            context,
            "acquire",
            vec![
                Wire::String(root.to_string_lossy().into_owned()),
                Wire::Object(control),
            ],
        )
        .await
        .map_err(bridge)?
    else {
        return Err(Error::Protocol("工作区锁返回错误类型".into()));
    };
    serde_json::from_str::<Result<()>>(&output).map_err(Error::from)?
}
