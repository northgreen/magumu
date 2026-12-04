//! 执行预算的配置、Schema 与真实 Reader 使用同一宿主声明。
use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn execution_budget_roundtrips_and_rejects_invalid_values(
        workers in 1usize..=8,
        capacity in 1usize..=128,
        invalid in prop_oneof![Just(0usize), 65usize..=1024],
    ) {
        let mut config = Config::demo();
        config.execution.workers = workers;
        config.execution.queue_capacity = capacity;
        let mut value = serde_json::to_value(&config).unwrap();
        let catalog = Catalog::builtin().unwrap().compile().unwrap();
        catalog.validate(&value).unwrap();
        let parsed = Config::parse(&value.to_string()).unwrap();
        prop_assert_eq!(parsed.execution.workers, workers);
        prop_assert_eq!(parsed.execution.queue_capacity, capacity);

        value["execution"]["workers"] = invalid.into();
        prop_assert!(Config::parse(&value.to_string()).is_err());
        prop_assert!(catalog.validate(&value).is_err());
        value["execution"]["workers"] = workers.into();
        value["execution"]["unknown_execution_field"] = true.into();
        prop_assert!(Config::parse(&value.to_string()).is_err());
        prop_assert!(catalog.validate(&value).is_err());
        value["execution"] = serde_json::Value::Null;
        prop_assert!(Config::parse(&value.to_string()).is_err());
        prop_assert!(catalog.validate(&value).is_err());
    }
}

#[tokio::test(flavor = "current_thread")]
async fn execution_reader_preserves_explicit_startup_budget() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = composition_host::Application::new();
            app.start().await.unwrap();
            let mut config = Config::demo();
            config.execution.workers = 2;
            config.execution.queue_capacity = 7;
            let document = serde_json::to_value(&config).unwrap();
            let reader = install(&app, &document).await.unwrap();
            let loaded = reader.bootstrap(config).await.unwrap();
            assert_eq!(loaded.execution.workers, 2);
            assert_eq!(loaded.execution.queue_capacity, 7);
            drop(reader);
            app.shutdown().await.unwrap();
        })
        .await;
}
