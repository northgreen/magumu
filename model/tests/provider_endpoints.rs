//! 内置HTTP地址在离线装配边界校验，自定义Adapter保留地址解释权。
use magumu_model::{Failure as Error, ProviderSettings, settings::descriptor};
use proptest::prelude::*;

fn provider(name: &str, adapter: &str, endpoint: &str) -> ProviderSettings {
    serde_json::from_value(serde_json::json!({
        "name": name,
        "adapter": adapter,
        "endpoint": endpoint,
        "models": [{
            "name": name,
            "model": name,
            "context_length": 8192,
        }],
    }))
    .unwrap()
}

proptest! {
    #[test]
    fn builtin_endpoints_use_the_transport_boundary_offline(
        name in "[a-z]{3,16}",
        port in 1024u16..u16::MAX,
    ) {
        for (adapter, schema) in [
            (descriptor::OPENAI, descriptor::openai_descriptor()),
            (descriptor::RESPONSES, descriptor::responses_descriptor()),
        ] {
            let endpoint = format!("http://127.0.0.1:{port}/{name}");
            let valid = provider(&name, adapter, &endpoint);
            prop_assert!(descriptor::validate(&schema, &valid).is_ok());
            for invalid in [
                format!("not-a-url/{name}"),
                format!("ftp://127.0.0.1/{name}"),
                format!("{endpoint}?query={name}"),
                format!("{endpoint}#{name}"),
                format!("http://{name}:value@127.0.0.1/{name}"),
            ] {
                let invalid = provider(&name, adapter, &invalid);
                prop_assert!(matches!(
                    descriptor::validate(&schema, &invalid),
                    Err(Error::Configuration(_))
                ));
            }
        }
    }

    #[test]
    fn custom_adapter_keeps_its_endpoint_interpretation(
        name in "[a-z]{3,16}",
    ) {
        let endpoint = format!("local:{name}");
        let custom = provider(&name, "custom-transport", &endpoint);
        prop_assert!(descriptor::validate(
            &descriptor::openai_descriptor(), &custom
        ).is_ok());
    }
}
