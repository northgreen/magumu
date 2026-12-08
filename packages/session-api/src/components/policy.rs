//! 受管客户端合同与真实后端委托；状态和注册权由宿主持有。
use crate::*;
use composition_compat::{
    Contract, Data, GuestContext, ObjectRef, component_interface,
};

use futures_util::future::LocalBoxFuture;
use std::rc::Rc;
/// 返回授权请求/回答对象的类型化契约
pub fn contract() -> Contract {
    PolicyService::contract()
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

/// 宿主提供的PermissionControl真实操作。
pub trait PermissionControlBackend {
    /// 委托受管操作 prepare。
    fn prepare(
        &self,
        text: String,
        agent: Option<Id>,
    ) -> composition_compat::Result<Result<Option<Command>>>;
    /// 委托受管操作 commands。
    fn commands(
        &self,
    ) -> composition_compat::Result<Vec<crate::permission::commands::Descriptor>>;
    /// 委托受管操作 execute。
    fn execute(
        &self,
        text: String,
        agent: Option<Id>,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<String>>>;
}
/// 只持有后端委托的PermissionControl公开合同。
pub struct PermissionControl {
    backend: Rc<dyn PermissionControlBackend>,
}
impl PermissionControl {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn PermissionControlBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(
    namespace = "agent",
    name = "permission_control",
    version = 1
)]
impl PermissionControl {
    /// 经真实后端执行 prepare。
    pub fn prepare(
        &self,
        text: String,
        agent: Option<Id>,
    ) -> composition_compat::Result<Result<Option<Command>>> {
        self.backend.prepare(text, agent)
    }
    /// 经真实后端执行 commands。
    pub fn commands(
        &self,
    ) -> composition_compat::Result<Vec<crate::permission::commands::Descriptor>>
    {
        self.backend.commands()
    }
    /// 经真实后端执行 execute。
    pub async fn execute(
        &self,
        text: String,
        agent: Option<Id>,
    ) -> composition_compat::Result<Result<String>> {
        self.backend.execute(text, agent).await
    }
}
/// 宿主提供的PolicyService真实操作。
pub trait PolicyServiceBackend {
    /// 委托受管操作 resource_confirmation。
    fn resource_confirmation(
        &self,
        context: GuestContext,
        input: Request,
        reason: crate::resources::ResourceError,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<Result<AuthorizationReply>>,
    >;
    /// 委托受管操作 authorize。
    fn authorize(
        &self,
        context: GuestContext,
        input: Request,
    ) -> LocalBoxFuture<
        '_,
        composition_compat::Result<Result<AuthorizationReply>>,
    >;
}
/// 只持有后端委托的PolicyService公开合同。
pub struct PolicyService {
    backend: Rc<dyn PolicyServiceBackend>,
}
impl PolicyService {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn PolicyServiceBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(namespace = "agent", name = "policy", version = 3)]
impl PolicyService {
    /// 经真实后端执行 resource_confirmation。
    pub async fn resource_confirmation(
        &self,
        context: GuestContext,
        input: Request,
        reason: crate::resources::ResourceError,
    ) -> composition_compat::Result<Result<AuthorizationReply>> {
        self.backend
            .resource_confirmation(context, input, reason)
            .await
    }
    /// 经真实后端执行 authorize。
    pub async fn authorize(
        &self,
        context: GuestContext,
        input: Request,
    ) -> composition_compat::Result<Result<AuthorizationReply>> {
        self.backend.authorize(context, input).await
    }
}
/// 宿主提供的AnswerService真实操作。
pub trait AnswerServiceBackend {
    /// 委托受管操作 wait。
    fn wait(
        &self,
        context: GuestContext,
        control: ObjectRef<super::control::CancellationService>,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<Answer>>>;
}
/// 只持有后端委托的AnswerService公开合同。
pub struct AnswerService {
    backend: Rc<dyn AnswerServiceBackend>,
}
impl AnswerService {
    /// 绑定真实宿主后端。
    pub fn new(backend: Rc<dyn AnswerServiceBackend>) -> Self {
        Self { backend }
    }
}
#[component_interface(namespace = "agent", name = "answer", version = 3)]
impl AnswerService {
    /// 经真实后端执行 wait。
    pub async fn wait(
        &self,
        context: GuestContext,
        control: ObjectRef<super::control::CancellationService>,
    ) -> composition_compat::Result<Result<Answer>> {
        self.backend.wait(context, control).await
    }
}

use composition_compat::ExportObject;
