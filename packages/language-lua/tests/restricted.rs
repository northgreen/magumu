use composition_compat::{Definition, Effect, Loader, Value, language};
use composition_core::View;
use composition_host::Application;
#[path = "../../test-support/language.rs"]
mod runtime;
#[tokio::test]
async fn a_portable_callback_cannot_borrow_the_consumers_private_service_directory()
 {
    tokio::task::LocalSet::new()
        .run_until(check_restricted())
        .await;
}
async fn check_restricted() {
    let app = Application::new();
    runtime::install(&app).await;
    let global = app.interfaces();
    for name in ["private.secret/v1", "test.language/v1"] {
        global.declare(name).unwrap();
    }
    let ex = app.executor();
    let loader = Loader::new(ex.clone(), global.clone());
    let secret = loader
        .native(
            Definition {
                name: "secret".into(),
                backend: "native".into(),
                source: String::new(),
                inject: vec![],
                provide: vec!["private.secret/v1".into()],
            },
            move |ctx, _| {
                let ex = ex.clone();
                Box::pin(async move {
                    ctx.provide(
                        "private.secret/v1",
                        ex.endpoint(|_, _| {
                            Box::pin(async {
                                Ok(Effect::read(Value::String(
                                    "private-data".into(),
                                )))
                            })
                        })?,
                    )
                    .await?;
                    Ok(Effect::read(Value::Null))
                })
            },
        )
        .unwrap();
    let secret = app.mount(secret, View::default()).await.unwrap();
    let source = "return function(ctx)
        ctx:provide('test.language/v1',function()
            return function(_,caller)
                local allowed=pcall(function()
                    caller:call('private.secret/v1',nil)
                end)
                return allowed and 'escaped' or 'denied'
            end
        end)
    end";
    let compiled = app
        .prepare_language(
            "lua",
            2,
            language::Prepare {
                name: "restricted".into(),
                source: source.into(),
                options: composition_compat::Data::Map(Default::default()),
                limits: language::Limits {
                    no_stdout: true,
                    ..Default::default()
                },
            },
        )
        .await
        .unwrap();
    let component = compiled
        .component(
            &app,
            Definition {
                name: "restricted-vm".into(),
                backend: "lua".into(),
                source: String::new(),
                inject: vec![],
                provide: vec!["test.language/v1".into()],
            },
            global.restricted(&["test.language/v1".into()]).unwrap(),
        )
        .unwrap();
    let guest = app.mount(component, View::default()).await.unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let tx = std::rc::Rc::new(std::cell::RefCell::new(Some(tx)));
    let consumer = loader
        .native(
            Definition {
                name: "authorized-consumer".into(),
                backend: "native".into(),
                source: String::new(),
                inject: vec![
                    "test.language/v1".into(),
                    "private.secret/v1".into(),
                ],
                provide: vec![],
            },
            move |ctx, _| {
                let tx = tx.clone();
                Box::pin(async move {
                    assert!(matches!(
                        ctx.call("private.secret/v1", Value::Null).await?,
                        Value::String(value) if value == "private-data"
                    ));
                    let Value::Handle(callback) =
                        ctx.call("test.language/v1", Value::Null).await?
                    else {
                        panic!("callback")
                    };
                    let value = ctx.invoke(callback, Value::Null).await?;
                    if let Some(tx) = tx.borrow_mut().take() {
                        let _ = tx.send(value);
                    }
                    Ok(Effect::read(Value::Null))
                })
            },
        )
        .unwrap();
    let consumer = app.mount(consumer, View::default()).await.unwrap();
    assert!(matches!(rx.await.unwrap(),Value::String(value)if value=="denied"));
    app.retire(consumer).await.unwrap();
    app.retire(guest).await.unwrap();
    app.retire(secret).await.unwrap();
    drop(compiled);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
