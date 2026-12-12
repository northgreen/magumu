//! Steady ConfigRef reads reuse the production binding and registration path.

use super::{
    Result, failure,
    measurement::{self, CallSamples},
    report::{Collection, WARMUP},
    require,
};
use composition_compat::{Data, Error};
use composition_config::{ConfigBinding, Definition, JsonSchema};
use composition_host::{
    Application,
    configuration::{self, CONTROL, ConfigurationControlClient},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// A bounded component segment; schema construction is outside read timing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(crate = "composition_config::schemars")]
struct Settings {
    /// Relative request deadline in milliseconds.
    idle_ms: u64,
    /// Synthetic component label without user or credential data.
    label: String,
}

pub(super) async fn sample(
    app: &Application,
    samples: usize,
) -> Result<Collection> {
    eprintln!("core baseline: steady configuration reads, {samples} samples");
    configuration::install(app).await?;
    let provider = app
        .provider(CONTROL)
        .await?
        .ok_or_else(|| failure("configuration control is absent"))?
        .fiber;
    let publisher = app
        .scope_root("baseline.config.publisher", vec![CONTROL.into()])
        .await?;
    let control = ConfigurationControlClient::new(
        publisher.require(CONTROL).await?,
        publisher.context(),
    )?;
    let value = Settings {
        idle_ms: 30_000,
        label: "component".repeat(128),
    };
    control
        .register(
            Definition::typed::<Settings>("baseline.settings")
                .map_err(failure)?,
            Data::from_json(serde_json::to_value(&value).map_err(failure)?)?,
        )
        .await?
        .map_err(failure)?;
    let binder = control
        .binder("baseline.settings".into())
        .await?
        .map_err(failure)?;
    let consumer = app.scope_root("baseline.config.consumer", vec![]).await?;
    let settings = ConfigBinding::<Settings>::new(binder.object)?
        .resolve(&consumer.context())
        .await?;
    let mut measurements = CallSamples::new(
        "configuration.steady_read",
        "ConfigRef.read through managed reader + typed decode; schema already bound",
        samples,
    );
    for round in 0..samples + WARMUP {
        let (observation, snapshot) =
            measurement::measure(settings.read()).await;
        require(
            snapshot?.value == value,
            "configuration snapshot changed fields",
        )?;
        measurements.record(round, observation);
    }
    consumer.close().await?;
    require(
        matches!(
            settings.read().await,
            Err(Error::Core(composition_core::Error::StaleActivation))
        ),
        "closed consumer retained a usable configuration reader",
    )?;
    drop((settings, control));
    publisher.close().await?;
    app.retire(provider).await?;
    let mut collection = Collection {
        series: measurements.into_series(),
        ..Collection::default()
    };
    collection.workload.insert("configuration".into(), json!({
        "definition": "baseline.settings", "label_bytes": value.label.len(),
        "registration": "once; schema compile and binding outside samples",
        "path": "host ConfigurationControl + ConfigBinding + ConfigRef.read",
    }));
    collection.verified("configuration_steady_read_verified");
    collection.verified("configuration_reader_rejects_closed_consumer");
    Ok(collection)
}
