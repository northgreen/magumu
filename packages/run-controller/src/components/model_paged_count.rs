//! Resolve the optional paged peer in the selected model's calling view.
use super::{bridge, contract};
use crate::components::providers;
use crate::{
    Application, Error, Result, model_bridge::paged_count::PagedCountOutcome,
};
use composition_compat::{GuestContext, Requirement, portable::ServiceRef};
use magumu_agent::model::Request;
use magumu_model::service::CountPageSource;

/// Count frozen pages from the active Run scope and drain the short count scope.
/// `Unsupported` leaves the page reader untouched.
pub(crate) async fn count_paged(
    application: &Application,
    alias: &str,
    header: Request,
    source: ServiceRef<CountPageSource>,
) -> Result<PagedCountOutcome> {
    let parent = composition_compat::active_context().ok_or_else(|| {
        Error::Protocol("分页模型计数需要受管调用作用域".into())
    })?;
    let primary = contract(alias).interface.key();
    let peer = providers::paged_model_contract(alias).interface;
    let peer_key = peer.key();
    let mut requirements = vec![Requirement::required(primary.clone())];
    let has_peer = match parent.describe(&peer_key) {
        Ok(_) => true,
        Err(composition_compat::Error::UnknownInterface(_)) => false,
        Err(error) => return Err(bridge(error)),
    };
    if has_peer {
        requirements.push(Requirement::optional(peer_key));
    }
    let scope = application
        .scope_in_with_requirements(&parent, "model.count_paged", requirements)
        .await
        .map_err(bridge)?;
    let result = count_bound(
        scope.context(),
        &primary,
        has_peer.then_some(peer),
        header,
        source,
    )
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|outcome| cleanup.map(|()| outcome))
}

async fn count_bound(
    caller: GuestContext,
    primary: &str,
    peer: Option<composition_compat::InterfaceId>,
    header: Request,
    source: ServiceRef<CountPageSource>,
) -> Result<PagedCountOutcome> {
    let model = caller.require_object(primary).await.map_err(bridge)?;
    let primary_owner = caller.provider_owner(primary).await.map_err(bridge)?;
    let Some(peer) = peer else {
        return Ok(PagedCountOutcome::Unsupported);
    };
    let key = peer.key();
    let Some(counter) =
        caller.require_optional_object(&key).await.map_err(bridge)?
    else {
        return Ok(PagedCountOutcome::Unsupported);
    };
    let peer_owner = caller.provider_owner(&key).await.map_err(bridge)?;
    if !primary_owner.same_owner(&peer_owner) || !model.shares_origin(&counter)
    {
        return Ok(PagedCountOutcome::Unsupported);
    }
    let _lease = primary_owner
        .pin_live()
        .await
        .map_err(composition_compat::Error::from)
        .map_err(bridge)?;
    let count =
        providers::ProviderPagedModelClient::new_at(counter, caller, peer)
            .map_err(bridge)?
            .count(header, source)
            .await
            .map_err(bridge)??;
    Ok(match count {
        Some(count) => PagedCountOutcome::Counted(count),
        None => PagedCountOutcome::Unsupported,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DemoModel, components::model, model_bridge::paged_count::publish_source,
    };
    use composition_compat::{ExportObject, in_context, portable::CallContext};
    use std::{cell::Cell, rc::Rc};
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn v6_model_never_uses_a_paged_peer_from_another_owner() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let app = Application::new();
                app.start().await.unwrap();
                let alias = "legacy/model";
                let base = model::contract(alias);
                app.provide(base.clone(), move |owner, executor| {
                    let base = base.clone();
                    Box::pin(async move {
                        model::export(
                            &executor,
                            owner,
                            base,
                            Rc::new(DemoModel),
                        )
                    })
                })
                .await
                .unwrap();
                let run =
                    app.scope("model.paged-test.run", vec![]).await.unwrap();
                assert_unsupported(&app, &run, alias).await;
                install_unrelated_peer(&app, alias).await;
                assert_unsupported(&app, &run, alias).await;
                assert!(
                    app.status()
                        .await
                        .unwrap()
                        .fibers
                        .iter()
                        .all(|fiber| { fiber.name != "model.count_paged" })
                );
                run.close().await.unwrap();
                app.shutdown().await.unwrap();
                assert_eq!(app.executor().live_endpoints(), 0);
            })
            .await;
    }

    async fn assert_unsupported(
        app: &Application,
        run: &composition_host::Scope,
        alias: &str,
    ) {
        let context =
            CallContext::local(run.context(), run.context(), app.executor());
        let reads = Rc::new(Cell::new(0));
        let observed = reads.clone();
        let source =
            publish_source(&context, CancellationToken::new(), move |_| {
                observed.set(observed.get() + 1);
                Box::pin(async { Ok(None) })
            })
            .unwrap();
        let header = Request {
            id: "legacy.paged-count".into(),
            messages: vec![],
            tools: vec![],
            thinking: magumu_agent::model::Thinking::Adaptive,
            output_limit: None,
            cache_key: None,
        };
        assert_eq!(
            in_context(run.context(), count_paged(app, alias, header, source))
                .await
                .unwrap(),
            PagedCountOutcome::Unsupported
        );
        assert_eq!(reads.get(), 0);
    }

    struct UnrelatedCounter;

    #[composition_compat::component_interface(
        namespace = "agent",
        name = "model_paged_template",
        version = 1
    )]
    impl UnrelatedCounter {
        pub fn count(
            &self,
            header: Request,
            source: ServiceRef<CountPageSource>,
        ) -> composition_compat::Result<Result<Option<u64>>> {
            let _ = (header, source);
            Ok(Ok(Some(999)))
        }
    }

    async fn install_unrelated_peer(app: &Application, alias: &str) {
        let descriptor = providers::paged_model_contract(alias);
        app.provide(descriptor.clone(), move |owner, executor| {
            let interface = descriptor.interface.clone();
            Box::pin(async move {
                Rc::new(UnrelatedCounter).export_owned(
                    &executor,
                    owner.core_owner(),
                    interface,
                )
            })
        })
        .await
        .unwrap();
    }
}
