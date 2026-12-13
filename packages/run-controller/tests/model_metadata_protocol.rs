//! 有效能力和报价经真实ComponentValue往返，数值与未知值保持类型。
use composition_compat::ComponentValue;
use magumu_run_controller::{
    Snapshot,
    model_catalog::{Metadata, Price, ResolvedMetadata},
    model_selection::ModelSelection,
};
use std::collections::BTreeMap;
#[test]
fn model_metadata_snapshot_keeps_numbers_unknowns_and_field_sources_typed() {
    let mut snapshot = Snapshot::default();
    snapshot.model_metadata.insert(
        "proxy/org/model".into(),
        ResolvedMetadata {
            metadata: Metadata {
                thinking_levels: None,
                context_length: Some(32768),
                max_output_tokens: Some(2048),
                input_modalities: Some(vec!["text".into(), "image".into()]),
                tools: None,
                reasoning: Some(false),
                cache: Some(true),
                price: Some(Price {
                    input_usd_per_million: Some(1.25),
                    output_usd_per_million: None,
                    cache_read_usd_per_million: Some(0.125),
                    cache_write_usd_per_million: None,
                }),
            },
            sources: BTreeMap::from([(
                "context_length".into(),
                "pi/builtin".into(),
            )]),
        },
    );
    snapshot.model_selections.insert(
        7,
        ModelSelection {
            requested: Some("missing/org/model".into()),
            resolved: "proxy/org/model".into(),
            reason: "default".into(),
        },
    );
    let restored =
        Snapshot::from_value(snapshot.into_value().unwrap()).unwrap();
    let metadata = &restored.model_metadata["proxy/org/model"];
    assert_eq!(metadata.metadata.context_length, Some(32768));
    assert_eq!(metadata.metadata.tools, None);
    assert_eq!(metadata.metadata.reasoning, Some(false));
    let price = metadata.metadata.price.as_ref().unwrap();
    assert_eq!(price.input_usd_per_million, Some(1.25));
    assert_eq!(price.output_usd_per_million, None);
    assert_eq!(metadata.sources["context_length"], "pi/builtin");
    assert_eq!(restored.model_selections[&7].resolved, "proxy/org/model");
    let mut types = BTreeMap::new();
    Snapshot::shape(&mut types);
    assert!(types.contains_key("agent.catalog_metadata/v2"));
    assert!(types.contains_key("agent.catalog_price/v1"));
    assert!(types.contains_key("agent.model_selection/v1"));
    assert!(types.contains_key("agent.snapshot/v11"));
}
