use composition_compat::*;
use composition_core::{FiberState, Runtime, View};
use composition_lua::LuaJit;
use std::{cell::RefCell, rc::Rc};

#[tokio::test]
async fn child_spawning_preserves_bounded_backend_execution_limits() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let mut loader =
                Loader::new(executor.clone(), Interfaces::default());
            loader
                .backend(
                    "lua",
                    composition_lua::BoundedLuaJit {
                        instruction_limit: 10_000,
                        timeout: std::time::Duration::from_secs(2),
                    },
                )
                .unwrap();
            let runtime = Runtime::new_local();
            let source = r#"return function(ctx)
                ctx:spawn('bounded-child',
                    'return function() while true do end end', {}, {})
            end"#;
            let parent = runtime
                .insert(
                    loader
                        .load(definition("bounded-parent", source, &[], &[]))
                        .unwrap(),
                    View::default(),
                )
                .await
                .unwrap();
            let snapshot = runtime
                .settle_timeout(std::time::Duration::from_secs(3))
                .await
                .unwrap();
            assert_eq!(snapshot.get(parent).unwrap().state, FiberState::Active);
            let child = snapshot
                .fibers
                .iter()
                .find(|fiber| fiber.parent == Some(parent))
                .unwrap();
            assert_eq!(child.state, FiberState::Failed);
            assert!(
                child
                    .error
                    .as_ref()
                    .unwrap()
                    .to_string()
                    .contains("budget exceeded")
            );
            runtime.shutdown().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
fn definition(
    name: &str,
    source: &str,
    inject: &[&str],
    provide: &[&str],
) -> Definition {
    Definition {
        name: name.into(),
        backend: "lua".into(),
        source: source.into(),
        inject: inject.iter().map(|s| (*s).into()).collect(),
        provide: provide.iter().map(|s| (*s).into()).collect(),
    }
}
#[tokio::test]
async fn kernel_capabilities_are_generic_objects_with_tasks_streams_and_owned_children()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let ex = LocalExecutor::new();
            let interfaces = Interfaces::default();
            interfaces.declare("kernel/v1").unwrap();
            interfaces.declare("sink/v1").unwrap();
            let mut loader = Loader::new(ex.clone(), interfaces);
            loader.backend("lua", LuaJit).unwrap();
            let loader = Rc::new(loader);
            let kernel = Kernel::new(loader.clone(), ex.clone());
            let local = ex.clone();
            let rt = Runtime::new_local();
            let kernel_provider = loader
                .native(
                    definition("kernel", "", &[], &["kernel/v1"]),
                    move |ctx, _| {
                        let kernel = kernel.clone();
                        let local = local.clone();
                        Box::pin(async move {
                            ctx.provide(
                                "kernel/v1",
                                local.endpoint(move |caller, _| {
                                    let kernel = kernel.clone();
                                    Box::pin(async move {
                                        Ok(Effect::read(Value::Object(kernel.context(caller)?)))
                                    })
                                })?,
                            )
                            .await?;
                            Ok(Effect::read(Value::Null))
                        })
                    },
                )
                .unwrap();
            rt.insert(kernel_provider, View::default()).await.unwrap();
            let outputs = Rc::new(RefCell::new(Vec::new()));
            let saved = outputs.clone();
            let local = ex.clone();
            let sink = loader
                .native(definition("sink", "", &[], &["sink/v1"]), move |ctx, _| {
                    let saved = saved.clone();
                    let local = local.clone();
                    Box::pin(async move {
                        ctx.provide(
                            "sink/v1",
                            local.endpoint(move |_, v| {
                                let saved = saved.clone();
                                Box::pin(async move {
                                    saved.borrow_mut().push(v);
                                    Ok(Effect::read(Value::Null))
                                })
                            })?,
                        )
                        .await?;
                        Ok(Effect::read(Value::Null))
                    })
                })
                .unwrap();
            rt.insert(sink, View::default()).await.unwrap();
            let child = serde_json::to_string(&definition(
                "dynamic-child",
                "return function(ctx) ctx:call('sink/v1','child-started') end",
                &["sink/v1"],
                &[],
            ))
            .unwrap();
            let source = format!(
                r#"return function(ctx)
            local kernel=ctx:call('kernel/v1',nil)
            local stream=kernel:stream(ctx:integer('1',false))
            stream:send('real-stream-value')
            local item=stream:next()
            assert(item.case=='item' and item.value=='real-stream-value')
            stream:close()
            assert(stream:next().case=='end')
            local task=kernel:task(function(value) return 'task:'..value end,'ready')
            assert(task:result()=='task:ready')
            assert(task:result()=='task:ready')
            local definition=ctx:json_decode([=[{child}]=])
            local child=kernel:view():spawn(definition)
            ctx:call('sink/v1','parent-ready')
            return function(cleanup) cleanup:call('sink/v1','first-cleanup') end,
                function(_,step)
                    step:call('sink/v1','second-step')
                    return step:continue(function(_,last)
                        last:call('sink/v1','third-step')
                        return nil,function(cleanup) cleanup:call('sink/v1','third-cleanup') end
                    end),function(cleanup) cleanup:call('sink/v1','second-cleanup') end
                end
        end"#
            );
            let parent = rt
                .insert(
                    loader
                        .load(definition(
                            "parent",
                            &source,
                            &["kernel/v1", "sink/v1"],
                            &[],
                        ))
                        .unwrap(),
                    View::default(),
                )
                .await
                .unwrap();
            let status = rt.settle().await.unwrap();
            assert_eq!(
                status.get(parent).unwrap().state,
                FiberState::Active,
                "{:?}",
                status.get(parent)
            );
            assert!(
                outputs
                    .borrow()
                    .iter()
                    .any(|v| v.string().ok() == Some("child-started"))
            );
            assert!(
                outputs
                    .borrow()
                    .iter()
                    .any(|v| v.string().ok() == Some("parent-ready"))
            );
            rt.retire(parent).await.unwrap();
            rt.settle().await.unwrap();
            let values = outputs
                .borrow()
                .iter()
                .filter_map(|v| v.string().ok().map(str::to_owned))
                .collect::<Vec<_>>();
            assert!(values.iter().any(|v| v == "second-step"));
            assert!(values.iter().any(|v| v == "third-step"));
            let cleanups = values
                .iter()
                .filter(|v| v.ends_with("cleanup"))
                .cloned()
                .collect::<Vec<_>>();
            assert_eq!(
                cleanups,
                vec!["third-cleanup", "second-cleanup", "first-cleanup"]
            );
            rt.shutdown().await.unwrap();
            drop(loader);
            ex.close().await.unwrap();
            assert_eq!(ex.live_endpoints(), 0);
        })
        .await;
}
