//! Managed DTO calls with fixed payloads and service graph sizes.

use super::{
    Result,
    measurement::{self, CallSamples},
    report::{Collection, WARMUP},
    require,
    service::{self, Payload},
};
use composition_compat::ComponentValue;
use composition_host::{Application, Scope};
use serde_json::json;

pub(super) async fn sample(
    app: &Application,
    samples: usize,
) -> Result<Collection> {
    let mut collection = Collection::default();
    for scale in [1, 16, 64] {
        eprintln!("core baseline: {scale} components, {samples} DTO samples");
        collection
            .series
            .extend(sample_scale(app, scale, samples).await?);
    }
    collection.workload.insert("core".into(), json!({
        "component_counts": [1, 16, 64],
        "small_text_bytes": service::SMALL_BYTES,
        "large_text_bytes": service::LARGE_BYTES,
        "chunk_count": 4, "dto": "baseline.payload/v1",
        "dispatch": "Scope.call -> Object.invoke -> core -> typed DTO echo",
        "input_preparation": "DTO allocation and Value conversion outside timing",
        "allocation_meter": "process-global System event counter; isolated binary",
        "peak": "additional live bytes above each call's starting live heap",
    }));
    collection.verified("managed_dto_roundtrip_checked");
    collection.verified("managed_service_error_preserved");
    collection.verified("single_application_identity_checked");
    Ok(collection)
}

async fn sample_scale(
    app: &Application,
    scale: usize,
    samples: usize,
) -> Result<Vec<super::report::Series>> {
    let owner = app.scope_root("baseline.scale.owner", vec![]).await?;
    for index in 0..scale {
        let name = format!("scale{scale}.echo{index}");
        app.mount_in(&owner.context(), service::component(app, &name, 0)?)
            .await?;
    }
    let interface = service::contract(&format!("scale{scale}.echo0"))
        .interface
        .key();
    let caller = app
        .scope_root("baseline.scale.caller", vec![interface.clone()])
        .await?;
    require(
        app.same_instance(&caller.application()),
        "caller application changed",
    )?;
    let object = caller.require(&interface).await?;
    require(
        matches!(caller.call(&object, "fail", vec![]).await,
            Err(error) if error == service::original_error()),
        "managed dispatch erased the original service error",
    )?;
    let mut series = Vec::new();
    for (label, bytes) in [
        ("small", service::SMALL_BYTES),
        ("large", service::LARGE_BYTES),
    ] {
        series.extend(
            sample_payload(&caller, &object, scale, label, bytes, samples)
                .await?,
        );
    }
    drop(object);
    caller.close().await?;
    owner.close().await?;
    require(
        app.status().await?.fibers.len() == 1,
        "scale teardown left fibers",
    )?;
    Ok(series)
}

async fn sample_payload(
    caller: &Scope,
    object: &composition_compat::Object,
    scale: usize,
    label: &str,
    bytes: usize,
    samples: usize,
) -> Result<Vec<super::report::Series>> {
    let prefix = format!("core.call.{label}.components_{scale}");
    let mut measurements = CallSamples::new(
        &prefix,
        "one strict typed DTO call through core; warm service graph",
        samples,
    );
    for round in 0..samples + WARMUP {
        let payload = Payload::new(bytes, round);
        let arguments = vec![payload.clone().into_value()?];
        let (observation, result) =
            measurement::measure(caller.call(object, "echo", arguments)).await;
        payload.check(result?)?;
        measurements.record(round, observation);
    }
    Ok(measurements.into_series())
}
