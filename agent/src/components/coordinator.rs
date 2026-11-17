//! 业务状态仍由单写者处理；此服务只提供受管的命令、快照和事件能力
use crate::*;
use composition_compat::{Contract, Effect, InterfaceId, Method, Object, Shape, Value as Wire};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use tokio::sync::{Mutex, watch};
use tokio_util::sync::CancellationToken;
pub const INTERFACE: &str = "agent.coordinator/v1";
fn identity(name: &str) -> InterfaceId {
    InterfaceId {
        namespace: "agent".into(),
        name: name.into(),
        major: 1,
    }
}
pub fn contract() -> Contract {
    Contract {
        interface: identity("coordinator"),
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "command".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::String,
                },
            ),
            (
                "snapshot".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            ),
            (
                "subscribe".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Object(identity("events")),
                },
            ),
        ]),
    }
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("调度组件调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
pub(crate) async fn install(
    application: &Application,
    client: Client,
    done: watch::Receiver<Option<Result<()>>>,
) -> Result<composition_compat::GuestContext> {
    let owner_slot = Rc::new(RefCell::new(None));
    let slot = owner_slot.clone();
    application.provide_with(contract(),vec![super::journal::INTERFACE.into(),super::workspace::INTERFACE.into()],move|owner,executor|{let client=client.clone();let done=done.clone();let slot=slot.clone();Box::pin(async move{
        *slot.borrow_mut()=Some(owner.clone());
        let stop=client.clone();let cleanup=executor.endpoint(move|_,_|{let stop=stop.clone();let mut done=done.clone();Box::pin(async move{Ok(Effect::new(Wire::Null,Box::new(move|cleanup_context|Box::pin(async move{
            if done.borrow().is_none(){if let Err(error)=stop.raw_shutdown_in(Some(cleanup_context)).await&&done.borrow().is_none(){return Err(foreign(error));}while done.borrow().is_none(){done.changed().await.map_err(foreign)?;}}
            done.borrow().clone().ok_or(composition_compat::Error::Closed)?.map_err(foreign)
        }))))})})?;owner.invoke(cleanup,Wire::Null).await?;
        let local=executor.clone();Object::export(&executor,owner,contract(),move|context,method,mut args|{let client=client.clone();let local=local.clone();Box::pin(async move{match method.as_str(){
            "command"=>{let Wire::String(input)=args.remove(0)else{unreachable!()};let command:Command=serde_json::from_str(&input).map_err(foreign)?;let output=client.raw_command(command).await;Ok(Effect::read(Wire::String(serde_json::to_string(&output).map_err(foreign)?)))},
            "snapshot"=>{let output=async{let mut snapshot=client.raw_snapshot().await?;snapshot.catalog=super::catalog::snapshot(&client.application()).await?;Ok::<_,Error>(snapshot)}.await;Ok(Effect::read(Wire::String(serde_json::to_string(&output).map_err(foreign)?)))},
            "subscribe"=>{
                let events=Rc::new(Mutex::new(client.subscribe()));let cancel=CancellationToken::new();let token=cancel.clone();let descriptor=Contract{interface:identity("events"),types:BTreeMap::new(),methods:BTreeMap::from([("next".into(),Method{arguments:vec![],output:Shape::String}),("close".into(),Method{arguments:vec![],output:Shape::Null})])};
                let object=Object::export(&local,context,descriptor,move|_,method,_|{let events=events.clone();let cancel=cancel.clone();Box::pin(async move{if method=="close"{cancel.cancel();return Ok(Effect::read(Wire::Null));}let mut events=events.lock().await;let output=tokio::select!{biased;_=cancel.cancelled()=>Err(Error::Cancelled),event=events.recv()=>event.map_err(|error|Error::Protocol(format!("事件流需重新获取快照：{error}")))};Ok(Effect::read(Wire::String(serde_json::to_string(&output).map_err(foreign)?)))})})?;
                Ok(Effect::new(Wire::Object(object),Box::new(move|_|Box::pin(async move{token.cancel();Ok(())}))))
            },_=>Err(composition_compat::Error::UnknownMethod(method))
        }})})
    })}).await.map_err(bridge)?;
    let owner = owner_slot.borrow_mut().take().ok_or(Error::Interrupted)?;
    Ok(owner)
}
async fn call(client: &Client, method: &str, args: Vec<Wire>) -> Result<String> {
    client.wait_ready().await?;
    let application = client.application();
    let scope = application
        .scope("coordinator.client", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let Wire::String(output) = scope.call(&object, method, args).await.map_err(bridge)? else {
            return Err(Error::Protocol("调度组件返回错误类型".into()));
        };
        Ok(output)
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|output| cleanup.map(|_| output))
}
pub(crate) async fn command(client: &Client, command: Command) -> Result<Id> {
    serde_json::from_str::<Result<Id>>(
        &call(
            client,
            "command",
            vec![Wire::String(serde_json::to_string(&command)?)],
        )
        .await?,
    )
    .map_err(Error::from)?
}
pub(crate) async fn snapshot(client: &Client) -> Result<Snapshot> {
    serde_json::from_str::<Result<Snapshot>>(&call(client, "snapshot", vec![]).await?)
        .map_err(Error::from)?
}
