use composition_compat::{Definition, language};
use composition_core::{FiberState, View};
use composition_host::Application;
#[allow(dead_code)]
#[path = "../../test-support/language.rs"]
mod runtime;
#[tokio::test]
async fn failed_language_inverse_keeps_faulted_resources_instead_of_reporting_safe_unload()
 {
    tokio::task::LocalSet::new().run_until(check_faults()).await;
}
async fn check_faults() {
    let app = Application::new();
    app.start().await.unwrap();
    let code = unsafe {
        composition_native::NativeLibrary::open_versioned(
            runtime::library_path(),
        )
    }
    .unwrap();
    let scope = app
        .scope_root("faulted.language-generation", vec![])
        .await
        .unwrap();
    let object = code.object(&app.executor(), scope.context()).unwrap();
    let object =
        composition_host::language::retain(scope, app.executor(), object)
            .unwrap();
    app.provide(language::contract("lua", 2), move |owner, ex| {
        let object = object.clone();
        Box::pin(async move {
            composition_host::language::discovery(&ex, owner, object)
        })
    })
    .await
    .unwrap();
    let request = language::Prepare {
        name: "cleanup-failure".into(),
        source: "return function(ctx)
            return function(cleanup)
                error('intentional cleanup failure')
            end
        end"
        .into(),
        options: composition_compat::Data::Map(Default::default()),
        limits: Default::default(),
    };
    let compiled = app.prepare_language("lua", 2, request).await.unwrap();
    let component = compiled
        .component(
            &app,
            Definition {
                name: "faulted-vm".into(),
                backend: "lua".into(),
                source: String::new(),
                inject: vec![],
                provide: vec![],
            },
            app.interfaces(),
        )
        .unwrap();
    let id = app.mount(component, View::default()).await.unwrap();
    assert!(app.retire(id).await.is_err());
    let status = app.status().await.unwrap();
    let vm = status.get(id).unwrap();
    assert_eq!(vm.state, FiberState::Faulted);
    assert!(vm.pending_effects > 0);
    assert!(vm.failed_effect.is_some());
    drop(compiled);
    assert!(app.shutdown().await.is_err());
    assert!(
        code.try_close().is_err(),
        "清理失败不能强卸载正在保留的运行时代码"
    );
}
