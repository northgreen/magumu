use composition_compat::{
    Contract, Definition, InterfaceId, Method, Shape, Value, language,
};
use composition_core::View;
use composition_host::Application;
#[path = "../../test-support/language.rs"]
mod runtime;
#[tokio::test]
async fn surviving_language_runtime_cannot_make_a_retired_business_object_callable()
 {
    tokio::task::LocalSet::new().run_until(check_stale()).await;
}
async fn check_stale() {
    let app = Application::new();
    runtime::install(&app).await;
    let contract = Contract {
        interface: InterfaceId {
            namespace: "test".into(),
            name: "portable_object".into(),
            major: 1,
        },
        types: Default::default(),
        methods: std::collections::BTreeMap::from([(
            "get".into(),
            Method {
                arguments: vec![],
                output: Shape::String,
            },
        )]),
    };
    let name = contract.interface.key();
    app.interfaces().declare_contract(contract).unwrap();
    let compiled = app
        .prepare_language(
            "lua",
            2,
            language::Prepare {
                name: "stale-object".into(),
                source: format!(
                    "return function(ctx)
            local object=ctx:object(ctx:describe('{name}'),{{
                get=function() return 'live' end
            }})
            ctx:provide_object(object)
        end"
                ),
                options: composition_compat::Data::Map(Default::default()),
                limits: Default::default(),
            },
        )
        .await
        .unwrap();
    let component = compiled
        .component(
            &app,
            Definition {
                name: "business-vm".into(),
                backend: "lua".into(),
                source: String::new(),
                inject: vec![],
                provide: vec![name.clone()],
            },
            app.interfaces()
                .restricted(std::slice::from_ref(&name))
                .unwrap(),
        )
        .unwrap();
    let id = app.mount(component, View::default()).await.unwrap();
    let scope = app.scope("get-object", vec![name.clone()]).await.unwrap();
    let old = scope.require(&name).await.unwrap();
    assert!(
        matches!(scope.call(&old,"get",vec![]).await.unwrap(),Value::String(value)if value=="live")
    );
    scope.close().await.unwrap();
    app.retire(id).await.unwrap();
    let scope = app.scope("stale-call", vec![]).await.unwrap();
    assert!(
        scope.call(&old, "get", vec![]).await.is_err(),
        "语言代码代次存活不能使业务旧对象继续调用"
    );
    scope.close().await.unwrap();
    drop(old);
    drop(compiled);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
