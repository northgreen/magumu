use composition_compat::{
    Contract, Definition, Effect, Loader, Method, Shape, Value, language,
};
use composition_core::View;
use composition_host::Application;
#[path = "../../test-support/language.rs"]
mod runtime;
#[tokio::test]
async fn portable_lua_preserves_values_child_limits_kernel_resources_and_inverse_order()
 {
    tokio::task::LocalSet::new().run_until(check_kernel()).await;
}
async fn check_kernel() {
    let app = Application::new();
    runtime::install(&app).await;
    let interfaces = composition_compat::Interfaces::default();
    for name in ["test.sink/v1", "test.language/v1"] {
        interfaces.declare(name).unwrap();
    }
    interfaces
        .declare_contract(Contract {
            interface: composition_compat::InterfaceId {
                namespace: "test".into(),
                name: "local".into(),
                major: 1,
            },
            types: Default::default(),
            methods: std::collections::BTreeMap::from([(
                "effect".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            )]),
        })
        .unwrap();
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let ready = std::rc::Rc::new(tokio::sync::Notify::new());
    let log = events.clone();
    let ex = app.executor();
    let loader = Loader::new(ex.clone(), interfaces.clone());
    let sink = loader
        .native(
            Definition {
                name: "sink".into(),
                backend: "native".into(),
                source: String::new(),
                inject: vec![],
                provide: vec!["test.sink/v1".into()],
            },
            move |ctx, _| {
                let (ex, log, ready) = (ex.clone(), log.clone(), ready.clone());
                Box::pin(async move {
                    ctx.provide(
                        "test.sink/v1",
                        ex.endpoint(move |_, value| {
                            let (log, ready) = (log.clone(), ready.clone());
                            Box::pin(async move {
                                let Value::String(event) = value else {
                                    panic!("string")
                                };
                                if event == "wait-child" {
                                    ready.notified().await;
                                } else {
                                    log.borrow_mut().push(event.clone());
                                    if event == "child-start" {
                                        ready.notify_one();
                                    }
                                }
                                Ok(Effect::read(Value::Null))
                            })
                        })?,
                    )
                    .await?;
                    Ok(Effect::read(Value::Null))
                })
            },
        )
        .unwrap();
    let sink = app.mount(sink, View::default()).await.unwrap();
    let source = r#"return function(ctx)
   local k=ctx:kernel();local stream=k:stream(ctx:integer('2',false))
   stream:send(ctx:json_decode('[null,[],{"x":null}]'))
   local item=stream:next();assert(item.case=='item');assert(ctx:json_encode(item.value)=='[null,[],{"x":null}]');stream:close()
   local record=ctx:record('PortableData',{n=ctx:integer('18446744073709551615',false)})
   assert(tostring(record.n)=='18446744073709551615')
   local variant=ctx:variant('PortableChoice','some',record)
   assert(variant.case=='some' and tostring(variant.value.n)=='18446744073709551615')
   local child=ctx:spawn('bounded-child',[=[return function(c)
    assert(jit==nil and os==nil and io==nil)
    c:call('test.sink/v1','child-start')
    return function(cleanup)cleanup:call('test.sink/v1','child-stop')end
   end]=],{{target='test.sink/v1',presence='Required'}},{})
   ctx:call('test.sink/v1','wait-child');ctx:retire(child)
   local task=k:task(function(value,caller)caller:call('test.sink/v1','task');return value end,'task-value')
   assert(task:result()=='task-value')
   local object=ctx:object(ctx:describe('test.local/v1'),{effect=function()
    ctx:call('test.sink/v1','method')
    return 'ok',function(cleanup)cleanup:call('test.sink/v1','method-undo')end
   end})
   assert(object:effect()=='ok')
   ctx:provide('test.language/v1',function()return 'ready'end)
   return function(cleanup)cleanup:call('test.sink/v1','root-undo')end
  end"#;
    let compiled = app
        .prepare_language(
            "lua",
            2,
            language::Prepare {
                name: "kernel-test".into(),
                source: source.into(),
                options: composition_compat::Data::Map(Default::default()),
                limits: language::Limits::tool(),
            },
        )
        .await
        .unwrap();
    let component = compiled
        .component(
            &app,
            Definition {
                name: "guest".into(),
                backend: "lua".into(),
                source: String::new(),
                inject: vec!["test.sink/v1".into()],
                provide: vec!["test.language/v1".into()],
            },
            interfaces,
        )
        .unwrap();
    let guest = app.mount(component, View::default()).await.unwrap();
    assert_eq!(
        &*events.borrow(),
        &["child-start", "child-stop", "task", "method"]
    );
    app.retire(guest).await.unwrap();
    assert_eq!(
        &*events.borrow(),
        &[
            "child-start",
            "child-stop",
            "task",
            "method",
            "root-undo",
            "method-undo"
        ]
    );
    app.retire(sink).await.unwrap();
    drop(compiled);
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
