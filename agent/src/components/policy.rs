//! 实时授权门面；决定来自Coordinator当前状态，不复制权限缓存
use crate::*;
use crate::{
    coordinator::Input,
    runner::{Authorization, WorkerEvent},
};
use composition_compat::{Contract, Effect, InterfaceId, Method, Object, Shape, Value as Wire};
use std::{collections::BTreeMap, rc::Rc};
use tokio::sync::{Mutex, oneshot};
use tokio_util::sync::CancellationToken;
pub const INTERFACE: &str = "agent.policy/v1";
fn identity(name: &str) -> InterfaceId {
    InterfaceId {
        namespace: "agent".into(),
        name: name.into(),
        major: 1,
    }
}
pub fn contract() -> Contract {
    Contract {
        interface: identity("policy"),
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "authorize".into(),
            Method {
                arguments: vec![Shape::String],
                output: Shape::Dynamic,
            },
        )]),
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    run: Id,
    spec: ToolSpec,
    call: ToolCall,
    approved: bool,
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("授权组件调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
fn variant(case: &str, value: Wire) -> Wire {
    Wire::Variant {
        type_name: "agent.authorization".into(),
        case: case.into(),
        value: Box::new(value),
    }
}
pub(crate) async fn install(application: &Application, client: Client) -> Result<()> {
    application.provide_with(contract(),vec![super::coordinator::INTERFACE.into()],move|owner,executor|{let client=client.clone();Box::pin(async move{let local=executor.clone();Object::export(&executor,owner,contract(),move|context,_,mut args|{let client=client.clone();let local=local.clone();Box::pin(async move{
        let Wire::String(input)=args.remove(0)else{unreachable!()};let request:Request=serde_json::from_str(&input).map_err(foreign)?;
        if request.spec.generation!=0{let actual=super::catalog::snapshot(&client.application()).await.map_err(foreign)?;let expected=serde_json::to_value(&request.spec).map_err(foreign)?;if !actual.iter().any(|spec|serde_json::to_value(spec).is_ok_and(|spec|spec==expected)){return Ok(Effect::read(variant("error",Wire::String(serde_json::to_string(&Error::ToolUnavailable(request.spec.name)).map_err(foreign)?))));}}
        let(tx,rx)=oneshot::channel();client.tx.send(Input::Worker(WorkerEvent::Authorize{run:request.run,spec:request.spec,call:request.call,approved:request.approved,reply:tx})).await.map_err(foreign)?;
        let output=match rx.await.map_err(foreign)?{
            Err(error)=>variant("error",Wire::String(serde_json::to_string(&error).map_err(foreign)?)),
            Ok(Authorization::Allowed)=>variant("allowed",Wire::Null),
            Ok(Authorization::Special(value))=>variant("special",Wire::String(serde_json::to_string(&value).map_err(foreign)?)),
            Ok(result)=>{let(case,answer)=match result{Authorization::Pending(answer)=>("pending",answer),Authorization::Wait(answer)=>("wait",answer),Authorization::Question(answer)=>("question",answer),_=>unreachable!()};
                let state=Rc::new(Mutex::new(AnswerState::Pending(answer)));let descriptor=Contract{interface:identity("answer"),types:BTreeMap::new(),methods:BTreeMap::from([("wait".into(),Method{arguments:vec![Shape::Object(super::control::identity())],output:Shape::String})])};
                let answer=Object::export(&local,context,descriptor,move|context,_,mut args|{let state=state.clone();Box::pin(async move{let Wire::Object(control)=args.remove(0)else{unreachable!()};let mut state=state.lock().await;let result=match &mut *state{AnswerState::Done(result)=>result.clone(),AnswerState::Pending(answer)=>{let result=tokio::select!{biased;_=control.invoke(&context,"wait",vec![])=>Err(Error::Cancelled),answer=answer=>answer.map_err(|_|Error::Cancelled)};*state=AnswerState::Done(result.clone());result}};Ok(Effect::read(Wire::String(serde_json::to_string(&result).map_err(foreign)?)))})})?;variant(case,Wire::Object(answer))
            }
        };Ok(Effect::read(output))
    })})})}).await.map_err(bridge)?;
    Ok(())
}
enum AnswerState {
    Pending(oneshot::Receiver<String>),
    Done(Result<String>),
}
pub(crate) enum Decision {
    Pending(PendingAnswer),
    Allowed,
    Special(serde_json::Value),
    Wait(PendingAnswer),
    Question(PendingAnswer),
}
pub(crate) struct PendingAnswer {
    scope: composition_host::Scope,
    object: Object,
}
impl PendingAnswer {
    pub async fn wait(self, cancel: &CancellationToken) -> Result<String> {
        let application = self.scope.context();
        let executor = self.object.clone();
        let host = self.scope.application();
        let (control, guard) =
            super::control::export(&host.executor(), application.clone(), cancel)?;
        let result = async {
            let Wire::String(output) = executor
                .invoke(&application, "wait", vec![Wire::Object(control)])
                .await
                .map_err(bridge)?
            else {
                return Err(Error::Protocol("授权回答返回错误类型".into()));
            };
            serde_json::from_str::<Result<String>>(&output).map_err(Error::from)?
        }
        .await;
        guard.0.cancel();
        let cleanup = self.scope.close().await.map_err(bridge);
        result.and_then(|value| cleanup.map(|_| value))
    }
}
pub(crate) async fn authorize(
    client: &Client,
    run: Id,
    spec: ToolSpec,
    call: ToolCall,
    approved: bool,
) -> Result<Decision> {
    let application = client.application();
    let scope = application
        .scope("policy.request", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let output = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let request = Request {
            run,
            spec,
            call,
            approved,
        };
        scope
            .call(
                &object,
                "authorize",
                vec![Wire::String(serde_json::to_string(&request)?)],
            )
            .await
            .map_err(bridge)
    }
    .await;
    let Wire::Variant {
        type_name,
        case,
        value,
    } = (match output {
        Ok(value) => value,
        Err(error) => {
            scope.close().await.map_err(bridge)?;
            return Err(error);
        }
    })
    else {
        scope.close().await.map_err(bridge)?;
        return Err(Error::Protocol("授权组件返回错误类型".into()));
    };
    if type_name != "agent.authorization" {
        scope.close().await.map_err(bridge)?;
        return Err(Error::Protocol("授权组件返回错误名义类型".into()));
    }
    match (case.as_str(), *value) {
        ("pending", Wire::Object(object)) => Ok(Decision::Pending(PendingAnswer { scope, object })),
        ("wait", Wire::Object(object)) => Ok(Decision::Wait(PendingAnswer { scope, object })),
        ("question", Wire::Object(object)) => {
            Ok(Decision::Question(PendingAnswer { scope, object }))
        }
        ("allowed", Wire::Null) => {
            scope.close().await.map_err(bridge)?;
            Ok(Decision::Allowed)
        }
        ("special", Wire::String(value)) => {
            scope.close().await.map_err(bridge)?;
            Ok(Decision::Special(serde_json::from_str(&value)?))
        }
        ("error", Wire::String(error)) => {
            scope.close().await.map_err(bridge)?;
            Err(serde_json::from_str(&error)?)
        }
        _ => {
            scope.close().await.map_err(bridge)?;
            Err(Error::Protocol("授权组件返回未知分支".into()))
        }
    }
}
