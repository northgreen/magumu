//! Real atomic discovery replacement and transitive capability revocation.

use super::{
    Result,
    measurement::elapsed,
    report::{Collection, Series, Unit, WARMUP},
    require, service,
};
use composition_compat::{CapabilityGrant, ComponentValue, Error, Object};
use composition_core::{DiscoveryChange, RealmId, View};
use composition_host::{Application, Scope};
use serde_json::json;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

pub(super) async fn sample(
    app: &Application,
    samples: usize,
) -> Result<Collection> {
    eprintln!("core baseline: replacement and revocation, {samples} samples");
    let mut collection = Collection::default();
    collection.series.extend(replacement(app, samples).await?);
    collection.series.push(revocation(app, samples).await?);
    collection.workload.insert("transitions".into(), json!({
        "replacement": "isolated View + PreparedAssembly + core.cutover",
        "publication": "atomic discovery batch; preparation outside timing",
        "old_handle_rejection": "cutover request through old-tree retirement and typed rejection",
        "revocation": "ancestor CapabilityGrant.revoke through delegated old Object.invoke",
        "external_error": "first checked-grant failure retains InvalidOperation; next is CapabilityRevoked",
    }));
    collection.verified("replacement_stale_handle_rejected");
    collection.verified("replacement_new_generation_checked");
    collection.verified("scope_authorization_checked");
    collection.verified("capability_revocation_error_preserved");
    Ok(collection)
}

async fn replacement(app: &Application, samples: usize) -> Result<Vec<Series>> {
    let interface = service::contract("replacement").interface.key();
    let mut current = app
        .mount(service::component(app, "replacement", 0)?, View::default())
        .await?;
    let probe = app.scope_root("baseline.old.handle.probe", vec![]).await?;
    let mut publish = Series::new(
        "core.replacement.publish",
        Unit::Nanoseconds,
        "one atomic core discovery cutover; staged candidate already Active",
        samples,
    );
    let mut rejection = Series::new(
        "core.replacement.old_handle_rejection",
        Unit::Nanoseconds,
        "cutover request to retired old tree and original StaleActivation error",
        samples,
    );
    for round in 0..samples + WARMUP {
        let old = resolve(app, &interface, round as u64).await?;
        let (candidate, change) =
            prepare_replacement(app, &interface, (round + 1) as u64).await?;
        let revision = app.runtime().discovery_revision().await?;
        let started = Instant::now();
        app.runtime().cutover(revision, vec![change]).await?;
        let publication_ns = elapsed(started);
        app.retire(current).await?;
        let stale = old.invoke(&probe.context(), "generation", vec![]).await;
        let rejection_ns = elapsed(started);
        require(
            matches!(
                stale,
                Err(Error::Core(composition_core::Error::StaleActivation))
            ),
            "old handle failed to retain the typed StaleActivation error",
        )?;
        drop(old);
        drop(resolve(app, &interface, (round + 1) as u64).await?);
        current = candidate;
        publish.record(round, publication_ns);
        rejection.record(round, rejection_ns);
    }
    probe.close().await?;
    app.retire(current).await?;
    Ok(vec![publish, rejection])
}

async fn prepare_replacement(
    app: &Application,
    interface: &str,
    generation: u64,
) -> Result<(composition_core::FiberId, DiscoveryChange)> {
    let key = app.interfaces().service_key(interface)?;
    let expected = app
        .provider(interface)
        .await?
        .ok_or_else(|| super::failure("replacement lost its old provider"))?;
    let staging = View::default()
        .isolate_service(key, RealmId::new())
        .stage_publication(vec![expected]);
    let root = app
        .mount(
            service::component(app, "replacement", generation)?,
            staging.clone(),
        )
        .await?;
    let candidate =
        app.runtime().provider(key, staging).await?.ok_or_else(|| {
            super::failure("replacement candidate has no binding")
        })?;
    Ok((
        root,
        DiscoveryChange {
            key,
            expected: Some(expected),
            candidate,
            view: View::default(),
        },
    ))
}

/// Retain the old provider's object while releasing its original caller scope.
async fn resolve(
    app: &Application,
    interface: &str,
    expected: u64,
) -> Result<Object> {
    let caller = app
        .scope_root("baseline.generation.reader", vec![interface.into()])
        .await?;
    let object = caller.require(interface).await?;
    let value = caller.call(&object, "generation", vec![]).await?;
    require(
        u64::from_value(value)? == expected,
        "discovery returned the wrong provider generation",
    )?;
    require(
        matches!(caller.call(&object, "fail", vec![]).await,
        Err(error) if error == service::original_error()),
        "replacement dispatch changed the original service error",
    )?;
    caller.close().await?;
    Ok(object)
}

async fn revocation(app: &Application, samples: usize) -> Result<Series> {
    let provider = app
        .mount(service::component(app, "revocation", 0)?, View::default())
        .await?;
    let interface = service::contract("revocation").interface.key();
    let caller = app
        .scope_root("baseline.revocation.caller", vec![interface.clone()])
        .await?;
    let context = caller.context();
    let mut series = Series::new(
        "core.revocation.old_handle_rejection",
        Unit::Nanoseconds,
        "ancestor revoke to existing delegated object rejection",
        samples,
    );
    for round in 0..samples + WARMUP {
        let grant = CapabilityGrant::default();
        let object =
            granted(app, &caller, &interface, grant.delegate()?).await?;
        u64::from_value(object.invoke(&context, "generation", vec![]).await?)?;
        let started = Instant::now();
        grant.revoke();
        let denied = object.invoke(&context, "generation", vec![]).await;
        let nanoseconds = elapsed(started);
        require(
            matches!(denied, Err(Error::CapabilityRevoked)),
            "revocation changed its original CapabilityRevoked error",
        )?;
        let fresh =
            granted(app, &caller, &interface, CapabilityGrant::default())
                .await?;
        fresh.invoke(&context, "generation", vec![]).await?;
        require(
            matches!(
                object.invoke(&context, "generation", vec![]).await,
                Err(Error::CapabilityRevoked)
            ),
            "fresh grant revived an old handle",
        )?;
        checked_error(app, &caller, &interface).await?;
        series.record(round, nanoseconds);
    }
    caller.close().await?;
    app.retire(provider).await?;
    Ok(series)
}

async fn granted(
    app: &Application,
    caller: &Scope,
    interface: &str,
    grant: CapabilityGrant,
) -> Result<Object> {
    caller
        .context()
        .with_interfaces(app.interfaces().guarded(grant)?)
        .require_object(interface)
        .await
}

async fn checked_error(
    app: &Application,
    caller: &Scope,
    interface: &str,
) -> Result<()> {
    let live = Arc::new(AtomicBool::new(true));
    let observed = live.clone();
    let original =
        Error::InvalidOperation("baseline external grant revoked".into());
    let retained = original.clone();
    let grant = CapabilityGrant::checked(move || {
        if observed.load(Ordering::Acquire) {
            return Ok(());
        }
        Err(retained.clone())
    })?;
    let object = granted(app, caller, interface, grant).await?;
    live.store(false, Ordering::Release);
    require(
        matches!(object.invoke(&caller.context(), "generation", vec![])
        .await, Err(error) if error == original),
        "checked grant erased its original typed error",
    )?;
    require(
        matches!(
            object.invoke(&caller.context(), "generation", vec![]).await,
            Err(Error::CapabilityRevoked)
        ),
        "checked grant did not permanently close its old handle",
    )
}
