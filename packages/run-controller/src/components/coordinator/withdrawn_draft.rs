//! 原 Coordinator 代次持有的撤回草稿查询。
use crate::coordinator::ActorClient;
use composition_compat::{
    Contract, ExportObject, GuestContext, LocalExecutor, Object,
};
use composition_core::ActivationOwner;
use futures_util::future::LocalBoxFuture;
use magumu_session_api::components::withdrawn_draft::{
    INTERFACE, WithdrawnDraft, WithdrawnDraftBackend, WithdrawnDraftQuery,
};
use magumu_session_api::{Error, Id, Result};
use std::rc::Rc;

struct DraftReader {
    actor: ActorClient,
    owner: ActivationOwner,
}

impl WithdrawnDraftBackend for DraftReader {
    fn read(
        &self,
        caller: GuestContext,
        id: Id,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<WithdrawnDraft>>>
    {
        Box::pin(async move {
            let provider = caller.provider_owner(INTERFACE).await?;
            if !provider.same_owner(&self.owner) {
                return Ok(Err(Error::PermissionDenied(
                    "caller is not bound to this withdrawn draft query".into(),
                )));
            }
            Ok(self.actor.raw_withdrawn_draft(id).await)
        })
    }
}

pub(super) fn contract() -> Contract {
    WithdrawnDraftQuery::contract()
}

pub(super) fn export(
    executor: &LocalExecutor,
    owner: GuestContext,
    actor: ActorClient,
) -> composition_compat::Result<Object> {
    let reader = Rc::new(DraftReader {
        actor,
        owner: owner.core_owner(),
    });
    Rc::new(WithdrawnDraftQuery::new(reader)).export(executor, owner)
}
