//! 可信宿主经原 Coordinator 代次读取一个会话轮次。
use crate::coordinator::ActorClient;
use composition_compat::{
    ExportObject, GuestContext, LocalExecutor, Object, component_interface,
};
use composition_core::ActivationOwner;
use magumu_session_api::{ConversationTurn, Error, Id, Result};
use std::rc::Rc;

/// 仅供可信宿主显式绑定的轮次查询接口。
pub const INTERFACE: &str = "app.conversation_turn_query/v1";

/// 原 Coordinator 持有的单轮只读视图。
pub struct TurnQuery {
    actor: ActorClient,
    owner: ActivationOwner,
}

#[component_interface(
    namespace = "app",
    name = "conversation_turn_query",
    version = 1
)]
impl TurnQuery {
    /// 返回指定 ID 的当前内存轮次；缺失或 Actor 关闭返回 Interrupted。
    pub async fn read(
        &self,
        caller: GuestContext,
        turn: Id,
    ) -> composition_compat::Result<Result<ConversationTurn>> {
        let provider = caller.provider_owner(INTERFACE).await?;
        if !provider.same_owner(&self.owner) {
            return Ok(Err(Error::PermissionDenied(
                "caller is not bound to this conversation turn query".into(),
            )));
        }
        Ok(self.actor.raw_conversation_turn(turn).await)
    }
}

pub(super) fn export(
    executor: &LocalExecutor,
    owner: GuestContext,
    actor: ActorClient,
) -> composition_compat::Result<Object> {
    let query = Rc::new(TurnQuery {
        actor,
        owner: owner.core_owner(),
    });
    query.export(executor, owner)
}
