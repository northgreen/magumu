//! 生产Manager替换无服务祖先时必须退役旧根及其异步回执
use super::assembly_tests::{contract, instance};
use super::*;
use composition_compat::Effect;
use std::cell::Cell;

fn events_contract() -> Contract {
    let mut contract = contract("events");
    contract
        .methods
        .insert("release".into(), contract.methods["get"].clone());
    contract
}

#[tokio::test]
async fn manager_replacement_reaps_empty_ancestors_and_async_resources() {
    tokio::task::LocalSet::new()
        .run_until(check_replacement())
        .await;
}
async fn check_replacement() {
    let application = Application::new();
    application.start().await.unwrap();
    test_language::install(&application).await;
    let live = Rc::new(Cell::new(0));
    let undone = Rc::new(Cell::new(0));
    let (active, completed) = (live.clone(), undone.clone());
    application
        .provide(events_contract(), move |owner, executor| {
            let (active, completed) = (active.clone(), completed.clone());
            Box::pin(async move {
                Object::export(
                    &executor,
                    owner,
                    events_contract(),
                    move |_, method, _| {
                        let (active, completed) =
                            (active.clone(), completed.clone());
                        Box::pin(async move {
                            if method == "release" {
                                tokio::task::yield_now().await;
                                active.set(active.get() - 1);
                                completed.set(completed.get() + 1);
                            } else {
                                active.set(active.get() + 1);
                            }
                            Ok(Effect::read(Wire::String("accepted".into())))
                        })
                    },
                )
            })
        })
        .await
        .unwrap();
    let manager = Manager::install(application.clone(), Tools::default())
        .await
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let mut root = instance(
        "empty-root",
        vec![instance("empty-middle", vec![instance("leaf", vec![])])],
    );
    root.definition.provides.clear();
    root.definition.requires = vec![events_contract().into()];
    root.definition.factory.source = r#"return function(ctx)
        ctx:require('fullassembly.events/v1'):get()
        return function(cleanup)
            cleanup:require('fullassembly.events/v1'):release()
        end
    end"#
        .into();
    let source = root.definition.factory.source.clone();
    let middle = root.definition.children[0].definition.as_mut();
    middle.provides.clear();
    middle.requires = vec![events_contract().into()];
    middle.factory.source = source;
    let manifest = serde_json::json!({
        "name": "ownership-assembly",
        "backend": "lua",
        "backend_version": 2,
        "path": "unused",
        "target": {
            "kind": "assembly",
            "definition": root.definition,
            "inputs": "root-value",
        },
    });
    let path = directory.path().join("assembly.json");
    std::fs::write(&path, manifest.to_string()).unwrap();
    manager.load_file(&path).await.unwrap();
    assert_eq!(live.get(), 2, "completed undo count: {}", undone.get());
    assert_eq!(undone.get(), 0);
    let baseline = application.status().await.unwrap().fibers.len();
    let endpoints = application.executor().live_endpoints();
    for round in 1..=4 {
        let old = manager.records.borrow()["ownership-assembly"].id;
        manager.reload("ownership-assembly").await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if application.status().await.unwrap().get(old).is_none() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("Manager must dispose the replaced ownership root");
        assert_eq!(live.get(), 2);
        assert_eq!(undone.get(), 2 * round);
        assert_eq!(application.status().await.unwrap().fibers.len(), baseline);
        assert_eq!(application.executor().live_endpoints(), endpoints);
        let scope = application
            .scope_root("reader", vec!["fullassembly.leaf/v1".into()])
            .await
            .unwrap();
        let leaf = scope.require("fullassembly.leaf/v1").await.unwrap();
        assert!(
            matches!(leaf.invoke(&scope.context(), "get", vec![]).await.unwrap(),
            Wire::String(value) if value == "input-leaf")
        );
        scope.close().await.unwrap();
    }
    manager.unload("ownership-assembly").await.unwrap();
    assert_eq!(live.get(), 0);
    assert_eq!(undone.get(), 10);
    application.shutdown().await.unwrap();
    assert_eq!(application.executor().live_endpoints(), 0);
}
