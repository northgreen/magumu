//! 可执行实测：cargo test -p composition_native --test performance -- --nocapture
//! System统计包含宿主与模块各自的分配请求，不把RSS当成活跃堆字节
#![cfg(target_os = "linux")]
#[path = "performance/allocator.rs"]
mod allocator;
#[path = "performance/fixture.rs"]
mod fixture;
#[path = "performance/service.rs"]
mod service;
use composition_compat::{
    ComponentValue, ExportObject, portable::factory::ComponentModule,
};
use composition_host::{Application, ComponentAssembly};
use composition_native::{NativeLibrary, Wire, codec};
use service::{Echo, EchoClient, EchoInputs};
use std::{hint::black_box, time::Instant};

#[test]
fn local_ffi_codec_and_twenty_unloads() {
    let mut fixture = fixture::Fixture::new();
    let allocator = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/performance/allocator.rs");
    let source = format!(
        "#[path={allocator:?}] mod allocator;\n{}\n\
         fn module() -> composition_native::sdk::Module {{\n\
         composition_native::sdk::Module::from_component::<Echo>() }}\n\
         composition_native::export_module!(module);\n\
         #[unsafe(no_mangle)]\n\
         pub extern \"C\" fn measure_stat(i: usize) -> u64 {{\n\
         allocator::snapshot()[i] }}\n\
         #[unsafe(no_mangle)] pub extern \"C\" fn measure_reset() {{\n\
         allocator::reset_peak(); }}",
        include_str!("performance/service.rs").replace("//!", "//"),
    );
    let path = fixture.build("echo", &source, false);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            codec_measurements();
            exercise(&path).await;
        }));
    fixture.check_host();
}
fn memory() -> serde_json::Value {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let read = |name| {
        status
            .lines()
            .find(|line| line.starts_with(name))
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u64>()
            .unwrap()
    };
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    let images = maps
        .lines()
        .filter(|line| line.contains("composition-module-"))
        .filter_map(|line| line.split_whitespace().nth(5))
        .collect::<std::collections::BTreeSet<_>>();
    serde_json::json!({
        "rss_kib": read("VmRSS:"),
        "hwm_kib": read("VmHWM:"),
        "mapped_images": images.len(),
    })
}
fn report(
    label: &str,
    count: usize,
    start: Instant,
    before: [u64; 4],
    after: [u64; 4],
) {
    let elapsed = start.elapsed().as_nanos();
    println!(
        "MEASURE {}",
        serde_json::json!({
            "label": label,
            "iterations": count,
            "ns_per_op": elapsed / count as u128,
            "allocation_calls": after[0] - before[0],
            "requested_bytes": after[1] - before[1],
            "live_before": before[2],
            "live_after": after[2],
            "peak_live": after[3],
            "process": memory(),
        })
    );
}
fn codec_measurements() {
    for size in [32, 4096, 65536] {
        let value = Wire::String("a".repeat(size));
        let bytes = codec::encode(&value).unwrap();
        for encode in [true, false] {
            allocator::reset_peak();
            let before = allocator::snapshot();
            let start = Instant::now();
            for _ in 0..1000 {
                if encode {
                    black_box(codec::encode(&value).unwrap());
                } else {
                    black_box(codec::decode::<Wire>(&bytes).unwrap());
                }
            }
            let after = allocator::snapshot();
            report(
                &format!(
                    "msgpack-{}-{size}",
                    if encode { "encode" } else { "decode" }
                ),
                1000,
                start,
                before,
                after,
            );
        }
    }
}
struct ModuleMeter {
    _library: libloading::Library,
    stat: unsafe extern "C" fn(usize) -> u64,
    reset: unsafe extern "C" fn(),
}
impl ModuleMeter {
    unsafe fn open(path: &std::path::Path) -> Self {
        let library = unsafe { libloading::Library::new(path) }.unwrap();
        let stat = unsafe { *library.get(b"measure_stat\0").unwrap() };
        let reset = unsafe { *library.get(b"measure_reset\0").unwrap() };
        Self {
            _library: library,
            stat,
            reset,
        }
    }
    fn snapshot(&self) -> [u64; 4] {
        std::array::from_fn(|i| unsafe { (self.stat)(i) })
    }
}
async fn install(
    app: &Application,
    library: Option<&NativeLibrary>,
) -> composition_host::InstalledComponent {
    let prepared = if let Some(library) = library {
        let library = library.clone();
        app.provide(library.contract().clone(), move |owner, executor| {
            let library = library.clone();
            Box::pin(async move { library.object(&executor, owner) })
        })
        .await
        .unwrap();
        let name = ComponentModule::interface_id().key();
        let scope =
            app.scope_root("prepare", vec![name.clone()]).await.unwrap();
        let prepared = app
            .prepare_component_module(
                scope.require(&name).await.unwrap(),
                scope.context(),
                EchoInputs {}.into_value().unwrap(),
            )
            .await
            .unwrap();
        scope.close().await.unwrap();
        prepared
    } else {
        Echo::prepare(EchoInputs {}).unwrap()
    };
    app.install_prepared(prepared).await.unwrap()
}
async fn exercise(path: &std::path::Path) {
    for external in [false, true] {
        // 使用原路径共享同一模块映像，使独立分配器读数来自实际执行的映像。
        let library =
            external.then(|| unsafe { NativeLibrary::open(path) }.unwrap());
        let meter = external.then(|| unsafe { ModuleMeter::open(path) });
        let app = Application::new();
        app.start().await.unwrap();
        let installed = install(&app, library.as_ref()).await;
        let name = Echo::interface_id().key();
        let scope =
            app.scope_root("measure", vec![name.clone()]).await.unwrap();
        let client = EchoClient::new(
            scope.require(&name).await.unwrap(),
            scope.context(),
        )
        .unwrap();
        for size in [32, 4096, 65536] {
            let input = "x".repeat(size);
            for _ in 0..10 {
                assert_eq!(client.echo(input.clone()).await.unwrap(), input);
            }
            allocator::reset_peak();
            if let Some(meter) = &meter {
                unsafe { (meter.reset)() };
            }
            let module_before = meter.as_ref().map(ModuleMeter::snapshot);
            let before = allocator::snapshot();
            let start = Instant::now();
            for _ in 0..1000 {
                assert_eq!(
                    black_box(client.echo(input.clone()).await.unwrap()),
                    input
                );
            }
            let after = allocator::snapshot();
            let label = format!(
                "{}-echo-{size}",
                if external { "ffi" } else { "local" }
            );
            report(&label, 1000, start, before, after);
            if let Some(meter) = &meter {
                let after = meter.snapshot();
                let before = module_before.unwrap();
                println!(
                    "MODULE_MEASURE {}",
                    serde_json::json!({
                        "label": label,
                        "allocation_calls": after[0] - before[0],
                        "requested_bytes": after[1] - before[1],
                        "live_before": before[2],
                        "live_after": after[2],
                        "peak_live": after[3],
                    })
                );
            }
        }
        let before = meter.as_ref().map(ModuleMeter::snapshot);
        for _ in 0..1000 {
            drop(client.child().await.unwrap());
        }
        let returned = meter.as_ref().map(ModuleMeter::snapshot);
        for _ in 0..1000 {
            client.abandoned().await.unwrap();
        }
        let abandoned = meter.as_ref().map(ModuleMeter::snapshot);
        println!(
            "TARGET_PRESSURE {}",
            serde_json::json!({
                "ffi": external,
                "before": before,
                "returned": returned,
                "abandoned": abandoned,
            })
        );
        scope.close().await.unwrap();
        installed.retire().await.unwrap();
        drop(client);
        let executor = app.executor();
        drop(installed);
        app.shutdown().await.unwrap();
        assert_eq!(executor.live_endpoints(), 0);
        if let Some(library) = library {
            for _ in 0..100 {
                if library.live_instances() == 0 {
                    break;
                }
                tokio::task::yield_now().await;
            }
            assert_eq!(library.live_instances(), 0);
            println!(
                "MODULE_AFTER_CLOSE {:?}",
                meter.as_ref().unwrap().snapshot()
            );
            assert_eq!(meter.as_ref().unwrap().snapshot()[2], 0);
            assert!(library.try_close().is_ok());
        }
        drop(meter);
    }
    unload_rounds(path).await;
}
async fn unload_rounds(path: &std::path::Path) {
    println!("UNLOAD_BASELINE {}", memory());
    for round in 1..=20 {
        let library = unsafe { NativeLibrary::open_versioned(path) }.unwrap();
        let app = Application::new();
        app.start().await.unwrap();
        let installed = install(&app, Some(&library)).await;
        let name = Echo::interface_id().key();
        let scope = app.scope_root("round", vec![name.clone()]).await.unwrap();
        let client = EchoClient::new(
            scope.require(&name).await.unwrap(),
            scope.context(),
        )
        .unwrap();
        for _ in 0..100 {
            drop(client.child().await.unwrap());
            client.abandoned().await.unwrap();
        }
        scope.close().await.unwrap();
        installed.retire().await.unwrap();
        assert!(client.echo("old".into()).await.is_err());
        drop(client);
        let executor = app.executor();
        drop(installed);
        app.shutdown().await.unwrap();
        assert_eq!(executor.live_endpoints(), 0);
        for _ in 0..100 {
            if library.live_instances() == 0 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(library.live_instances(), 0);
        assert!(library.try_close().is_ok());
        assert_eq!(memory()["mapped_images"], 0);
        println!("UNLOAD {round} instances=0 endpoints=0 {}", memory());
    }
}
