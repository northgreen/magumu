//! 实时授权门面；决定来自Coordinator当前状态，不复制权限缓存
use crate::*;
use crate::{
    coordinator::Input,
    runner::{Authorization, WorkerEvent},
};
use composition_compat::{
    Contract, ExportObject, GuestContext, LocalExecutor, Object, ObjectRef, Value as Wire,
    component_interface,
};
use std::rc::Rc;
use tokio::sync::{Mutex, oneshot};
use tokio_util::sync::CancellationToken;
pub const INTERFACE: &str = "agent.policy/v1";
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_policy_and_answer_keep_previous_wire_contracts() {
        let policy = Contract {
            interface: InterfaceId {
                namespace: "agent".into(),
                name: "policy".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "authorize".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::Dynamic,
                },
            )]),
        };
        let answer = Contract {
            interface: InterfaceId {
                namespace: "agent".into(),
                name: "answer".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "wait".into(),
                Method {
                    arguments: vec![Shape::Object(InterfaceId {
                        namespace: "agent".into(),
                        name: "cancellation".into(),
                        major: 1,
                    })],
                    output: Shape::String,
                },
            )]),
        };
        assert_eq!(
            contract().fingerprint().unwrap(),
            policy.fingerprint().unwrap()
        );
        assert_eq!(
            AnswerService::contract().fingerprint().unwrap(),
            answer.fingerprint().unwrap()
        );
    }
}
pub fn contract() -> Contract {
    PolicyService::contract()
}
struct PolicyService {
    client: Client,
    executor: LocalExecutor,
}
#[component_interface(namespace = "agent", name = "policy", version = 1)]
impl PolicyService {
    pub async fn authorize(
        &self,
        context: GuestContext,
        input: String,
    ) -> composition_compat::Result<Wire> {
        request_authorization(self.client.clone(), self.executor.clone(), context, input).await
    }
}
struct AnswerService {
    state: Rc<Mutex<AnswerState>>,
}
#[component_interface(namespace = "agent", name = "answer", version = 1)]
impl AnswerService {
    pub async fn wait(
        &self,
        context: GuestContext,
        control: ObjectRef<super::control::CancellationService>,
    ) -> composition_compat::Result<String> {
        let control = super::control::CancellationServiceClient::new(control.object, context)?;
        wait_for_answer(self.state.clone(), control).await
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
    application
        .install::<PolicyAssembly>(PolicyAssemblyInputs { client })
        .await
        .map_err(bridge)?;
    Ok(())
}
#[derive(composition_host::Component)]
#[component(contracts=vec![contract()],exports=export_policy_assembly)]
struct PolicyAssembly {
    #[inject]
    _coordinator: super::coordinator::CoordinatorServiceClient,
    #[input]
    client: Client,
}
fn export_policy_assembly(
    instance: Rc<PolicyAssembly>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    Ok(vec![export_policy(
        &executor,
        owner,
        instance.client.clone(),
    )?])
}
fn export_policy(
    executor: &LocalExecutor,
    owner: GuestContext,
    client: Client,
) -> composition_compat::Result<Object> {
    Rc::new(PolicyService {
        client,
        executor: executor.clone(),
    })
    .export(executor, owner)
}
async fn request_authorization(
    client: Client,
    executor: LocalExecutor,
    context: GuestContext,
    input: String,
) -> composition_compat::Result<Wire> {
    let request: Request = serde_json::from_str(&input).map_err(foreign)?;
    if !current_tool(&client, &request.spec).await? {
        let error = Error::ToolUnavailable(request.spec.name);
        return Ok(variant("error", json_value(&error)?));
    }
    let (reply, answer) = oneshot::channel();
    client
        .tx
        .send(Input::Worker(WorkerEvent::Authorize {
            run: request.run,
            spec: request.spec,
            call: request.call,
            approved: request.approved,
            reply,
        }))
        .await
        .map_err(foreign)?;
    let decision = answer.await.map_err(foreign)?;
    export_decision(&executor, context, decision)
}
async fn current_tool(client: &Client, spec: &ToolSpec) -> composition_compat::Result<bool> {
    if spec.generation == 0 {
        return Ok(true);
    }
    let actual = super::catalog::snapshot(&client.application())
        .await
        .map_err(foreign)?;
    let expected = serde_json::to_value(spec).map_err(foreign)?;
    Ok(actual
        .iter()
        .any(|spec| serde_json::to_value(spec).is_ok_and(|spec| spec == expected)))
}
fn json_value(value: &impl serde::Serialize) -> composition_compat::Result<Wire> {
    Ok(Wire::String(serde_json::to_string(value).map_err(foreign)?))
}
fn export_decision(
    executor: &LocalExecutor,
    context: GuestContext,
    decision: Result<Authorization>,
) -> composition_compat::Result<Wire> {
    let (case, answer) = match decision {
        Err(error) => return Ok(variant("error", json_value(&error)?)),
        Ok(Authorization::Allowed) => return Ok(variant("allowed", Wire::Null)),
        Ok(Authorization::Special(value)) => return Ok(variant("special", json_value(&value)?)),
        Ok(Authorization::Pending(answer)) => ("pending", answer),
        Ok(Authorization::Wait(answer)) => ("wait", answer),
        Ok(Authorization::Question(answer)) => ("question", answer),
    };
    let state = Rc::new(Mutex::new(AnswerState::Pending(answer)));
    let answer = Rc::new(AnswerService { state }).export(executor, context)?;
    Ok(variant(case, Wire::Object(answer)))
}
/// 锁保护一次性接收者与缓存终态；重复wait复用同一答案，取消优先于排队答案
async fn wait_for_answer(
    state: Rc<Mutex<AnswerState>>,
    control: super::control::CancellationServiceClient,
) -> composition_compat::Result<String> {
    let mut state = state.lock().await;
    let result = match &mut *state {
        AnswerState::Done(result) => result.clone(),
        AnswerState::Pending(answer) => {
            let result = tokio::select! {
                biased;
                _ = control.wait() => Err(Error::Cancelled),
                answer = answer => answer.map_err(|_| Error::Cancelled),
            };
            *state = AnswerState::Done(result.clone());
            result
        }
    };
    serde_json::to_string(&result).map_err(foreign)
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
            let client = AnswerServiceClient::new(executor, application).map_err(bridge)?;
            let control = ObjectRef::new(control).map_err(bridge)?;
            let output = client.wait(control).await.map_err(bridge)?;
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
        let client = PolicyServiceClient::new(object, scope.context()).map_err(bridge)?;
        client
            .authorize(serde_json::to_string(&request)?)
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
