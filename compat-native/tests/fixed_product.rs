//! 完全未知业务宿主：只链接通用宿主/ABI/契约，不导入展示器或DTO实现
#![cfg(target_os = "linux")]
#[path = "performance/fixture.rs"]
mod fixture;
use composition_compat::portable::factory::{
    ComponentModule, ComponentModuleClient,
};
use composition_compat::{
    Contract, Error, ExportObject, Shape, Value, ValueMap,
};
use composition_host::Application;
use composition_native::NativeLibrary;

// /proc/self/maps是进程级观察；两个入口必须覆盖构建、运行及最终断言。
// 辅助函数不再充当test入口，避免物理门禁递归获取同一把锁。
static PRODUCT_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn fixed_unknown_host_consumes_official_presenter() {
    let _isolation = PRODUCT_GATE.lock().unwrap();
    consume_official_presenter();
}

fn consume_official_presenter() {
    let mut fixture = fixture::Fixture::new();
    // 检查最终链接产物，不以Cargo曾编译过哪些dev-dependency判断未知性。
    let symbols = std::process::Command::new("nm")
        .arg("-C")
        .arg(std::env::current_exe().unwrap())
        .output()
        .unwrap();
    assert!(symbols.status.success());
    let symbols = String::from_utf8(symbols.stdout).unwrap();
    for forbidden in [
        "magumu_tool_presenter::",
        "magumu_tui::",
        "magumu_orchestration::",
    ] {
        assert!(
            !symbols.contains(forbidden),
            "静态链接业务实现: {forbidden}"
        );
    }
    println!(
        "HOST_SYMBOL_CHECK no magumu_tool_presenter/magumu_tui/magumu_orchestration symbols"
    );
    let source = include_str!("../../tool-presenter-module/src/lib.rs");
    let path = fixture.build("official_presenter", source, true);
    if std::env::var("RUNTIME_PROJECT_MODE").as_deref() == Ok("per-thread") {
        for round in 1..=20 {
            let path = path.clone();
            std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(
                        tokio::task::LocalSet::new()
                            .run_until(exercise(&path, round)),
                    );
            })
            .join()
            .unwrap();
            println!("AFTER_THREAD_EXIT {round} {}", residency());
        }
        fixture.check_host();
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            for round in 1..=20 {
                exercise(&path, round).await;
            }
        }));
    fixture.check_host();
}
/// 显式物理卸载门禁与功能验收分开；保留全部20轮观测后再拒绝驻留
#[test]
fn official_presenter_physical_unload_gate() {
    let _isolation = PRODUCT_GATE.lock().unwrap();
    assert!(std::env::var_os("RUNTIME_PROJECT_MODE").is_none());
    consume_official_presenter();
    assert_eq!(
        residency()["mapped_images"],
        0,
        "正式业务仍有内核代码映像驻留"
    );
}
/// 仅从运行时describe得到的形状构造数据；不静态引用任何业务Rust类型
fn sample(contract: &Contract, shape: &Shape, depth: usize) -> Value {
    assert!(depth < 32, "测试样例不接受无界递归契约");
    match shape {
        Shape::Dynamic | Shape::Null => Value::Null,
        Shape::Bool => Value::Bool(false),
        Shape::Integer { signed: true, .. } => Value::Integer(0),
        Shape::Integer { .. } => Value::Unsigned(0),
        Shape::Float { .. } => Value::Float(0.0),
        Shape::String => Value::String(String::new()),
        Shape::Bytes => Value::Bytes(vec![]),
        Shape::List(_) => Value::List(vec![]),
        Shape::Map(_) => Value::Map(ValueMap::new()),
        Shape::Tuple(shapes) => Value::List(
            shapes
                .iter()
                .map(|s| sample(contract, s, depth + 1))
                .collect(),
        ),
        Shape::Record(fields) => Value::Map(
            fields
                .iter()
                .map(|(k, s)| (k.clone(), sample(contract, s, depth + 1)))
                .collect(),
        ),
        Shape::Ref(name) => {
            let value = sample(contract, &contract.types[name], depth + 1);
            match value {
                Value::Map(fields) => Value::Record {
                    type_name: name.clone(),
                    fields,
                },
                Value::Variant { case, value, .. } => Value::Variant {
                    type_name: name.clone(),
                    case,
                    value,
                },
                value => value,
            }
        }
        Shape::Variant(cases) => {
            let (case, shape) = cases
                .get_key_value("None")
                .unwrap_or_else(|| cases.first_key_value().unwrap());
            Value::Variant {
                type_name: if cases.contains_key("none") {
                    "Option".into()
                } else {
                    String::new()
                },
                case: case.clone(),
                value: Box::new(sample(contract, shape, depth + 1)),
            }
        }
        Shape::Callable | Shape::Object(_) => {
            panic!("本业务请求不应含执行能力")
        }
    }
}
fn fields(value: &mut Value) -> &mut ValueMap {
    match value {
        Value::Map(fields) | Value::Record { fields, .. } => fields,
        _ => panic!("期望describe公开的record"),
    }
}
async fn exercise(path: &std::path::Path, round: usize) {
    let library = unsafe { NativeLibrary::open_versioned(path) }.unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    let code = library.clone();
    app.provide(code.contract().clone(), move |owner, executor| {
        let code = code.clone();
        Box::pin(async move { code.object(&executor, owner) })
    })
    .await
    .unwrap();
    let key = ComponentModule::interface_id().key();
    let prepare = app
        .scope_root("unknown.prepare", vec![key.clone()])
        .await
        .unwrap();
    let object = prepare.require(&key).await.unwrap();
    let module =
        ComponentModuleClient::new(object.clone(), prepare.context()).unwrap();
    let schema = module.describe().await.unwrap();
    let inputs = sample(&schema, &schema.methods["inputs"].arguments[0], 0);
    let prepared = app
        .prepare_component_module(object, prepare.context(), inputs)
        .await
        .unwrap();
    assert!(prepared.dependencies().is_empty());
    assert_eq!(prepared.contracts().len(), 1);
    let contract = prepared.contracts()[0].clone();
    assert_eq!(contract.interface.key(), "ui.tool_presenter/v2");
    let fingerprint = contract.fingerprint().unwrap();
    drop(module);
    prepare.close().await.unwrap();
    let installed = app.install_prepared(prepared).await.unwrap();
    let scope = app
        .scope_root("unknown.consume", vec![contract.interface.key()])
        .await
        .unwrap();
    let object = scope.require(&contract.interface.key()).await.unwrap();
    assert_eq!(object.fingerprint(), fingerprint);
    let mut request =
        sample(&contract, &contract.methods["project"].arguments[0], 0);
    fields(&mut request).insert("version".into(), Value::Unsigned(2));
    fields(&mut request).insert(
        "content_version".into(),
        Value::String("unknown-host".into()),
    );
    let execution = fields(&mut request).get_mut("execution").unwrap();
    fields(execution).insert("name".into(), Value::String("fs.read".into()));
    fields(execution).insert(
        "arguments".into(),
        Value::Map(ValueMap::from([(
            "path".into(),
            Value::String("not-on-disk.rs".into()),
        )])),
    );
    fields(execution).insert("state".into(), Value::String("Completed".into()));
    let output = fields(execution).get_mut("output").unwrap();
    if let Value::Variant { case, value, .. } = output {
        *case = "some".into();
        *value = Box::new(Value::Map(ValueMap::from([(
            "content".into(),
            Value::String("fn main() { let FIXED_UNKNOWN_HOST = 42; }".into()),
        )])));
    } else {
        panic!("output应为显式Option变体")
    }
    let valid_request = request.clone();
    if std::env::var("RUNTIME_PROJECT_MODE").as_deref() != Ok("no-project") {
        let result = scope
            .call(&object, "project", vec![request.clone()])
            .await
            .unwrap();
        contract.check_output("project", &result).unwrap();
        assert!(format!("{result:?}").contains("FIXED_UNKNOWN_HOST"));
        assert!(format!("{result:?}").contains("syntax.keyword"));
        fields(&mut request).insert("version".into(), Value::Unsigned(3));
        assert!(matches!(
            scope.call(&object, "project", vec![request]).await,
            Err(Error::InvalidOperation(_))
        ));
    }
    // 保留同一 caller，证明旧业务对象因提供者退役拒绝，caller 仍保持打开
    installed.retire().await.unwrap();
    assert!(
        scope
            .call(&object, "project", vec![valid_request])
            .await
            .is_err()
    );
    drop(object);
    scope.close().await.unwrap();
    drop(installed);
    let executor = app.executor();
    app.shutdown().await.unwrap();
    drop(app);
    assert_eq!(executor.live_endpoints(), 0);
    for _ in 0..100 {
        if library.live_instances() == 0 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(library.live_instances(), 0);
    assert!(library.try_close().is_ok());
    let resources = residency();
    println!(
        "UNKNOWN_ROUND {round} fingerprint={fingerprint} \
         instances=0 endpoints=0 {resources}"
    );
}
/// 内核映射观测不等同于NativeLibrary代码租约计数
fn residency() -> serde_json::Value {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let kib = |key| {
        status
            .lines()
            .find(|s| s.starts_with(key))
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
    let threads = std::fs::read_dir("/proc/self/task").unwrap().count();
    serde_json::json!({
        "rss_kib": kib("VmRSS:"),
        "hwm_kib": kib("VmHWM:"),
        "mapped_images": images.len(),
        "threads": threads,
    })
}
