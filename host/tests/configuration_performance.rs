//! 配置读取的独立System分配计数；不把构造/编译成本混入稳定查询。
#[path = "../../compat-native/tests/performance/allocator.rs"]
mod allocator;
use composition_compat::Data;
use composition_config::{ConfigBinding, Definition, JsonSchema};
use composition_host::{Application, configuration::*};
use serde::{Deserialize, Serialize};
use std::time::Instant;

/// 具有普通文本和数值字段的单段配置；不包含其他组件的设置。
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(crate = "composition_config::schemars")]
struct Settings {
    /// 相对请求期限，单位毫秒。
    idle_ms: u64,
    /// 模拟有界组件文本，不是密钥或用户正文。
    label: String,
}
#[tokio::test(flavor = "current_thread")]
#[ignore = "独立运行以测分配与峰值，不与其他负载竞争"]
async fn scoped_configuration_read_allocation_and_latency() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            install(&app).await.unwrap();
            let publisher = app
                .scope_root("benchmark.config.publisher", vec![CONTROL.into()])
                .await
                .unwrap();
            let control = ConfigurationControlClient::new(
                publisher.require(CONTROL).await.unwrap(),
                publisher.context(),
            )
            .unwrap();
            let value = Settings {
                idle_ms: 30000,
                label: "component".repeat(128),
            };
            let started = Instant::now();
            control
                .register(
                    Definition::typed::<Settings>("benchmark.settings").unwrap(),
                    Data::from_json(serde_json::to_value(&value).unwrap()).unwrap(),
                )
                .await
                .unwrap()
                .unwrap();
            let registration_us = started.elapsed().as_micros();
            let binder = control
                .binder("benchmark.settings".into())
                .await
                .unwrap()
                .unwrap();
            let consumer = app
                .scope_root("benchmark.config.consumer", vec![])
                .await
                .unwrap();
            let settings = ConfigBinding::<Settings>::new(binder.object)
                .unwrap()
                .resolve(&consumer.context())
                .await
                .unwrap();
            for _ in 0..16 {
                assert_eq!(settings.read().await.unwrap().value.idle_ms, 30000);
            }

            allocator::reset_peak();
            let before = allocator::snapshot();
            let mut samples = Vec::with_capacity(256);
            for _ in 0..256 {
                let started = Instant::now();
                let snapshot = settings.read().await.unwrap();
                assert_eq!(snapshot.value.label.len(), value.label.len());
                samples.push(started.elapsed().as_micros());
            }
            let after = allocator::snapshot();
            samples.sort_unstable();
            println!(
                "CONFIG_READ registration_us={} p50_us={} p95_us={} allocations_per_read={} \
             allocated_bytes_per_read={} additional_peak_bytes={}",
                registration_us,
                samples[128],
                samples[243],
                (after[0] - before[0]) / 256,
                (after[1] - before[1]) / 256,
                after[3].saturating_sub(before[2]),
            );
            consumer.close().await.unwrap();
            publisher.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
