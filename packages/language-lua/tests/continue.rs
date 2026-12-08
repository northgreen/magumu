//! ABI v2工厂保留Continue阶段和每阶段逆操作，不把后续阶段吞进一次激活
use composition_compat::{Data, Definition, Effect, Loader, Value, language};
use composition_core::View;
use composition_host::Application;
use std::{cell::RefCell, rc::Rc};
#[path = "../../test-support/language.rs"]
mod runtime;

#[tokio::test]
async fn compiled_factory_continues_and_reverses_each_stage_in_order() {
    tokio::task::LocalSet::new().run_until(check_stages()).await;
}
async fn check_stages() {
    let app = Application::new();
    runtime::install(&app).await;
    let interfaces = app.interfaces();
    interfaces.declare("test.events/v1").unwrap();
    let events = Rc::new(RefCell::new(Vec::new()));
    let loader = Loader::new(app.executor(), interfaces.clone());
    let log = events.clone();
    let executor = app.executor();
    let sink = loader
        .native(
            Definition {
                name: "events".into(),
                backend: "native".into(),
                source: String::new(),
                inject: vec![],
                provide: vec!["test.events/v1".into()],
            },
            move |context, _| {
                let (events, executor) = (log.clone(), executor.clone());
                Box::pin(async move {
                    let endpoint = executor.endpoint(move |_, input| {
                        let events = events.clone();
                        Box::pin(async move {
                            let Value::String(event) = input else {
                                panic!("event")
                            };
                            events.borrow_mut().push(event);
                            Ok(Effect::read(Value::Null))
                        })
                    })?;
                    context.provide("test.events/v1", endpoint).await?;
                    Ok(Effect::read(Value::Null))
                })
            },
        )
        .unwrap();
    let sink = app.mount(sink, View::default()).await.unwrap();
    let source = r#"return function(ctx)
        ctx:call('test.events/v1','first')
        return function(cleanup) cleanup:call('test.events/v1','undo-first') end,
            function(_,step)
                step:call('test.events/v1','second')
                return step:continue(function(_,last)
                    last:call('test.events/v1','third')
                    return nil,function(cleanup)
                        cleanup:call('test.events/v1','undo-third')
                    end
                end),function(cleanup)
                    cleanup:call('test.events/v1','undo-second')
                end
            end
    end"#;
    let compiled = app
        .prepare_language(
            "lua",
            2,
            language::Prepare {
                name: "stages.lua".into(),
                source: source.into(),
                options: Data::Map(Default::default()),
                limits: language::Limits::tool(),
            },
        )
        .await
        .unwrap();
    let component = compiled
        .component(
            &app,
            Definition {
                name: "stages".into(),
                backend: "lua".into(),
                source: String::new(),
                inject: vec!["test.events/v1".into()],
                provide: vec![],
            },
            interfaces,
        )
        .unwrap();
    let guest = app.mount(component, View::default()).await.unwrap();
    assert_eq!(&*events.borrow(), &["first", "second", "third"]);
    app.retire(guest).await.unwrap();
    assert_eq!(
        &*events.borrow(),
        &[
            "first",
            "second",
            "third",
            "undo-third",
            "undo-second",
            "undo-first",
        ]
    );
    app.retire(sink).await.unwrap();
    drop(compiled);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
