//! 类型化装配与文件入口共享语义校验，生成边界输入比较完整错误信息。
use magumu_knowledge::MaintenanceConfig;
use proptest::prelude::*;

fn timing() -> impl Strategy<Value = u64> {
    prop_oneof![8 => 3u64..31_622_400_000, 1 => Just(0), 1 => any::<u64>()]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn typed_and_json_validation_have_identical_outcomes(
        schedule in timing(),
        lease in timing(),
        window in timing(),
        request in 1u64..65_536,
        extra in 0u64..131_072,
        enabled in any::<bool>(),
        model in "[a-z]{0,8}/[a-z]{0,12}",
        money in proptest::option::of(any::<u64>()),
        price in proptest::option::of(any::<u64>()),
        invalid_budget in any::<bool>(),
    ) {
        let config = MaintenanceConfig {
            schedule_ms: schedule,
            lease_ms: lease,
            window_ms: window,
            max_request_tokens: request,
            window_tokens: if invalid_budget { 0 } else { request + extra },
            enabled,
            model,
            window_money_micros: money,
            price_per_million_micros: price,
            ..MaintenanceConfig::default()
        };
        let typed = config.validate().map_err(|error| error.to_string());
        let input = serde_json::to_string(&config).unwrap();
        let file = MaintenanceConfig::parse_json(&input)
            .map(|_| ())
            .map_err(|error| error.to_string());
        prop_assert_eq!(typed, file);
    }
}
