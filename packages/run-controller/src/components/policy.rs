//! 实时授权门面；决定来自Coordinator当前状态，不复制权限缓存
use crate::coordinator::ActorClient as Client;
use crate::*;
use crate::{
    coordinator::Input,
    runner::{Authorization, WorkerEvent},
};
use composition_compat::{
    Contract, Data, ExportObject, GuestContext, LocalExecutor, Object,
    ObjectRef, component_interface,
};
use std::rc::Rc;
use tokio::sync::{Mutex, oneshot};
use tokio_util::sync::CancellationToken;
/// 实时授权服务的固定接口身份
pub const INTERFACE: &str = "agent.policy/v3";
#[cfg(test)]
mod tests {
    use super::*;
    use composition_compat::{InterfaceId, Method, Shape};
    use std::collections::BTreeMap;
    #[test]
    fn generated_policy_and_answer_reject_previous_wire_contracts() {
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
        assert_ne!(
            contract().fingerprint().unwrap(),
            policy.fingerprint().unwrap()
        );
        assert_ne!(
            AnswerService::contract().fingerprint().unwrap(),
            answer.fingerprint().unwrap()
        );
    }
}
/// 返回授权请求/回答对象的类型化契约
pub fn contract() -> Contract {
    PolicyService::contract()
}
struct PolicyService {
    client: Client,
    executor: LocalExecutor,
}
/// 可信用户的权限控制能力；普通组件清单禁止申请。
pub struct PermissionControl {
    client: Client,
}
#[component_interface(
    namespace = "agent",
    name = "permission_control",
    version = 1
)]
impl PermissionControl {
    /// 将可信用户文本解析为所属命令；UI仍沿原宿主提交队列执行。
    pub fn prepare(
        &self,
        text: String,
        agent: Option<Id>,
    ) -> composition_compat::Result<Result<Option<Command>>> {
        Ok(crate::permission::commands::prepare(&text, agent)
            .map(|(_, command)| command))
    }
    /// 权限所有者发布命令及其唯一参数语法。
    pub fn commands(
        &self,
    ) -> composition_compat::Result<Vec<crate::permission::commands::Descriptor>>
    {
        Ok(crate::permission::commands::descriptors())
    }
    /// 提交可信用户文本，变更在Journal检查点成功后返回。
    pub async fn execute(
        &self,
        text: String,
        agent: Option<Id>,
    ) -> composition_compat::Result<Result<String>> {
        Ok(
            crate::permission::commands::execute(&self.client, &text, agent)
                .await,
        )
    }
}
#[component_interface(namespace = "agent", name = "policy", version = 3)]
impl PolicyService {
    /// 资源风险确认始终进入真实Question，不接受YOLO或模型自行批准。
    pub async fn resource_confirmation(
        &self,
        context: GuestContext,
        input: Request,
        reason: crate::resources::ResourceError,
    ) -> composition_compat::Result<Result<AuthorizationReply>> {
        crate::capability::service::snapshot(&self.client.application())
            .await
            .map_err(foreign)?;
        let (reply, answer) = oneshot::channel();
        self.client
            .tx
            .send(Input::Worker(WorkerEvent::ResourceQuestion {
                run: input.run,
                spec: input.spec,
                call: input.call,
                reason,
                reply,
            }))
            .await
            .map_err(foreign)?;
        let decision = answer.await.map_err(foreign)?;
        export_decision(&self.executor, context, decision)
    }
    pub async fn authorize(
        &self,
        context: GuestContext,
        input: Request,
    ) -> composition_compat::Result<Result<AuthorizationReply>> {
        request_authorization(
            self.client.clone(),
            self.executor.clone(),
            context,
            input,
        )
        .await
    }
}
/// 归属于请求 Scope 的单次回答能力，不缓存旧授权结论
pub struct AnswerService {
    state: Rc<Mutex<AnswerState>>,
}
#[component_interface(namespace = "agent", name = "answer", version = 3)]
impl AnswerService {
    /// 可取消地等待可信用户或后台准备结果，保留明确业务结果分类
    ///
    /// control 取消不能伪装成人工拒绝，也不绕过后续实时执行权复核
    pub async fn wait(
        &self,
        context: GuestContext,
        control: ObjectRef<super::control::CancellationService>,
    ) -> composition_compat::Result<Result<Answer>> {
        let control = super::control::CancellationServiceClient::new(
            control.object,
            context,
        )?;
        wait_for_answer(self.state.clone(), control).await
    }
}
/// 将执行时快照送到单写者重新判定，不接受模型任意主体身份
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "agent.authorization_request", version = 2)]
pub struct Request {
    /// 精确 Run ID，沿它核对 Task lease 与 Agent 归属
    pub run: Id,
    /// 本次请求看到的完整工具及注册代次
    pub spec: ToolSpec,
    /// 待执行调用和参数
    pub call: ToolCall,
    /// 是否已经满足人工确认；不跳过角色/租约/代次校验
    pub approved: bool,
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("授权组件调用失败：{error}"))
}
fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::Script(error.to_string())
}
/// 回答对象仍归请求 Scope；授权分支不能被开放 Map 或字符串伪造。
#[derive(composition_compat::ComponentValue)]
#[component_value(name = "agent.authorization", version = 3)]
pub enum AuthorizationReply {
    /// 当前执行权检查通过
    Allowed,
    /// 特殊受管工具直接返回业务值
    Special {
        /// 已校验的结果数据
        value: Data,
    },
    /// 后台准备或检索仍在进行
    Pending {
        /// 单次可取消回答能力
        answer: ObjectRef<AnswerService>,
    },
    /// 等待用户批准
    Wait {
        /// 只返回类型化批准结论的能力
        answer: ObjectRef<AnswerService>,
    },
    /// 等待用户问题回答，不能由自动批准代替
    Question {
        /// 保留用户原文的回答能力
        answer: ObjectRef<AnswerService>,
    },
}
/// 回答只在来源边界分类；用户正文永不用于解析准备结果或授权状态。
#[derive(Clone, Debug, PartialEq, composition_compat::ComponentValue)]
#[component_value(name = "agent.answer_value", version = 2)]
pub enum Answer {
    /// 子 Run 排空后的独立结果；失败保留显式错误。
    Subagent {
        /// 实际子 Run 身份。
        run: Id,
        /// 子任务正文。
        result: String,
        /// 子任务失败或取消。
        error: Option<Error>,
    },
    /// 用户回答，永不据正文推断授权状态
    User {
        /// 原始用户正文
        text: String,
    },
    /// 用户或可信规则的明确批准结果
    Approval {
        /// 是否批准本次确认
        allowed: bool,
    },
    /// Lua 准备完成，不是用户文本
    PreparedLua,
    /// 已完成授权和可见去重的知识结果
    Knowledge {
        /// 结构化检索页
        page: crate::knowledge::SearchPage,
    },
}
pub(crate) async fn install(
    application: &Application,
    client: Client,
) -> Result<()> {
    application
        .install::<PolicyAssembly>(PolicyAssemblyInputs {
            client: client.clone(),
        })
        .await
        .map_err(bridge)?;
    application
        .install::<PermissionAssembly>(PermissionAssemblyInputs { client })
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

// 可信控制与可替换授权门面分别持有代码owner，共享唯一Coordinator状态。
// 替换授权实现不能连带撤销用户的管理入口。
#[derive(composition_host::Component)]
#[component(
    contracts = vec![PermissionControl::contract()],
    exports = export_permission_assembly
)]
struct PermissionAssembly {
    #[inject]
    _coordinator: super::coordinator::CoordinatorServiceClient,
    #[input]
    client: Client,
}

fn export_permission_assembly(
    instance: Rc<PermissionAssembly>,
    owner: GuestContext,
    executor: LocalExecutor,
) -> composition_compat::Result<Vec<Object>> {
    let service = Rc::new(PermissionControl {
        client: instance.client.clone(),
    });
    Ok(vec![service.export(&executor, owner)?])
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
    request: Request,
) -> composition_compat::Result<Result<AuthorizationReply>> {
    crate::capability::service::snapshot(&client.application())
        .await
        .map_err(foreign)?;
    if !current_tool(&client, &request.spec).await? {
        let error = Error::ToolUnavailable(request.spec.name);
        return Ok(Err(error));
    }
    let (reply, answer) = oneshot::channel();
    let catalog = if matches!(
        request.spec.name.as_str(),
        "tools.list" | "tools.capabilities"
    ) {
        Some(
            super::catalog::snapshot(&client.application())
                .await
                .map_err(foreign)?,
        )
    } else {
        None
    };
    client
        .tx
        .send(Input::Worker(WorkerEvent::Authorize {
            run: request.run,
            spec: request.spec,
            call: request.call,
            approved: request.approved,
            catalog,
            reply,
        }))
        .await
        .map_err(foreign)?;
    let decision = answer.await.map_err(foreign)?;
    export_decision(&executor, context, decision)
}
async fn current_tool(
    client: &Client,
    spec: &ToolSpec,
) -> composition_compat::Result<bool> {
    if spec.generation == 0 {
        return Ok(true);
    }
    let actual = super::catalog::snapshot(&client.application())
        .await
        .map_err(foreign)?;
    Ok(actual.iter().any(|actual| actual == spec))
}
fn export_decision(
    executor: &LocalExecutor,
    context: GuestContext,
    decision: Result<Authorization>,
) -> composition_compat::Result<Result<AuthorizationReply>> {
    Ok(Ok(match decision {
        Err(error) => return Ok(Err(error)),
        Ok(Authorization::Allowed) => AuthorizationReply::Allowed,
        Ok(Authorization::Special(value)) => AuthorizationReply::Special {
            value: crate::protocol::data(value)?,
        },
        Ok(Authorization::Pending(answer)) => AuthorizationReply::Pending {
            answer: export_answer(executor, context, answer)?,
        },
        Ok(Authorization::Wait(answer)) => AuthorizationReply::Wait {
            answer: export_answer(executor, context, answer)?,
        },
        Ok(Authorization::Question(answer)) => AuthorizationReply::Question {
            answer: export_answer(executor, context, answer)?,
        },
    }))
}
fn export_answer(
    executor: &LocalExecutor,
    context: GuestContext,
    answer: oneshot::Receiver<Result<Answer>>,
) -> composition_compat::Result<ObjectRef<AnswerService>> {
    let state = Rc::new(Mutex::new(AnswerState::Pending(answer)));
    let answer = Rc::new(AnswerService { state }).export(executor, context)?;
    ObjectRef::new(answer)
}
/// 锁保护一次性接收者与缓存终态；重复wait复用同一答案，取消优先于排队答案
async fn wait_for_answer(
    state: Rc<Mutex<AnswerState>>,
    control: super::control::CancellationServiceClient,
) -> composition_compat::Result<Result<Answer>> {
    let mut state = state.lock().await;
    let result = match &mut *state {
        AnswerState::Done(result) => result.clone(),
        AnswerState::Pending(answer) => {
            let result = tokio::select! {
                biased;
                _ = control.wait() => Err(Error::Cancelled),
                answer = answer => answer.unwrap_or(Err(Error::Cancelled)),
            };
            *state = AnswerState::Done(result.clone());
            result
        }
    };
    Ok(result)
}
enum AnswerState {
    Pending(oneshot::Receiver<Result<Answer>>),
    Done(Result<Answer>),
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
    pub async fn wait(self, cancel: &CancellationToken) -> Result<Answer> {
        let application = self.scope.context();
        let executor = self.object.clone();
        let host = self.scope.application();
        let (control, guard) = super::control::export(
            &host.executor(),
            application.clone(),
            cancel,
        )?;
        let result = async {
            let client = AnswerServiceClient::new(executor, application)
                .map_err(bridge)?;
            let control = ObjectRef::new(control).map_err(bridge)?;
            client.wait(control).await.map_err(bridge)?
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
        let client = PolicyServiceClient::new(object, scope.context())
            .map_err(bridge)?;
        client.authorize(request).await.map_err(bridge)
    }
    .await;
    let output = match output {
        Ok(Ok(value)) => value,
        Ok(Err(error)) | Err(error) => {
            scope.close().await.map_err(bridge)?;
            return Err(error);
        }
    };
    match output {
        AuthorizationReply::Pending { answer } => {
            Ok(Decision::Pending(PendingAnswer {
                scope,
                object: answer.object,
            }))
        }
        AuthorizationReply::Wait { answer } => {
            Ok(Decision::Wait(PendingAnswer {
                scope,
                object: answer.object,
            }))
        }
        AuthorizationReply::Question { answer } => {
            Ok(Decision::Question(PendingAnswer {
                scope,
                object: answer.object,
            }))
        }
        AuthorizationReply::Allowed => {
            scope.close().await.map_err(bridge)?;
            Ok(Decision::Allowed)
        }
        AuthorizationReply::Special { value } => {
            scope.close().await.map_err(bridge)?;
            Ok(Decision::Special(
                crate::protocol::json(value).map_err(bridge)?,
            ))
        }
    }
}
/// 复用原回答对象、取消观察和持久化确认，不创建第二套批准状态。
pub(crate) async fn resource_confirmation(
    client: &Client,
    run: Id,
    spec: ToolSpec,
    call: ToolCall,
    reason: crate::resources::ResourceError,
) -> Result<PendingAnswer> {
    let scope = client
        .application()
        .scope("policy.resource", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let object = scope.require(INTERFACE).await.map_err(bridge)?;
    let policy =
        PolicyServiceClient::new(object, scope.context()).map_err(bridge)?;
    let result = policy
        .resource_confirmation(
            Request {
                run,
                spec,
                call,
                approved: false,
            },
            reason,
        )
        .await
        .map_err(bridge)?;
    match result {
        Ok(AuthorizationReply::Question { answer }) => Ok(PendingAnswer {
            scope,
            object: answer.object,
        }),
        Ok(_) => {
            scope.close().await.map_err(bridge)?;
            Err(Error::Protocol("资源确认未返回Question".into()))
        }
        Err(error) => {
            scope.close().await.map_err(bridge)?;
            Err(error)
        }
    }
}
