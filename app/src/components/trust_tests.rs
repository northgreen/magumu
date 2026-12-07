//! profile批准、持久化与撤销必须作用于已经运行的Lua和已转交graph对象
use super::*;
use composition_compat::{
    CapabilityGrant, Contract, InterfaceId, Method, Shape,
};
use composition_host::graph::GraphControlClient;

#[tokio::test]
async fn explicit_full_product_profile_persists_and_revokes_live_subject_and_graph_delegate()
 {
    tokio::task::LocalSet::new().run_until(check_trust()).await;
}

async fn check_trust() {
    let app = Application::new();
    app.start().await.unwrap();
    test_language::install(&app).await;
    let manager = Manager::install(app.clone(), Tools::default())
        .await
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let trust = directory.path().join("trust.json");
    manager.set_trust_file(trust.clone()).unwrap();
    let contract = Contract {
        interface: InterfaceId {
            namespace: "app".into(),
            name: "late_authority".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "ping".into(),
            Method {
                arguments: vec![],
                output: Shape::String,
            },
        )]),
    };
    let source = directory.path().join("authority.lua");
    std::fs::write(
        &source,
        r#"return function(ctx)
        local graph = ctx:capability('graph')
        return ctx:object(ctx:describe('app.late_authority/v1'), {
            ping = function() return 'live' end
        })
    end"#,
    )
    .unwrap();
    let manifest = directory.path().join("authority.json");
    std::fs::write(
        &manifest,
        serde_json::json!({
            "name": "authority",
            "backend": "lua",
            "backend_version": 2,
            "path": "authority.lua",
            "target": {
                "kind": "service",
                "interface": "app.late_authority/v1",
                "contract": contract,
            },
        })
        .to_string(),
    )
    .unwrap();

    // 同一文件未批准时被拒绝；一次显式批准后无产品命名空间黑名单
    assert!(manager.load_file(&manifest).await.is_err());
    manager.approve_full_product(&manifest).await.unwrap();
    let mut reopened = trust::TrustStore::open(trust.clone()).unwrap();
    assert!(
        reopened
            .grant(Some(&manifest), "authority")
            .unwrap()
            .is_some()
    );
    // 可信清单经不可信目录symlink传入，源码仍绑定规范清单父目录
    #[cfg(unix)]
    let load_path = {
        let attack = directory.path().join("untrusted");
        std::fs::create_dir(&attack).unwrap();
        std::fs::write(
            attack.join("authority.lua"),
            "error('symlink_source_hijack')",
        )
        .unwrap();
        let link = attack.join("authority.json");
        std::os::unix::fs::symlink(&manifest, &link).unwrap();
        link
    };
    #[cfg(not(unix))]
    let load_path = manifest.clone();
    manager.load_file(&load_path).await.unwrap();
    let original = app
        .provider("app.late_authority/v1")
        .await
        .unwrap()
        .unwrap();
    let scope = app
        .scope_root("caller", vec!["app.late_authority/v1".into()])
        .await
        .unwrap();
    let service = scope.require("app.late_authority/v1").await.unwrap();
    assert!(matches!(
        service.invoke(&scope.context(), "ping", vec![]).await.unwrap(),
        Wire::String(value) if value == "live"
    ));
    let graph_object = manager
        .records
        .borrow()
        .get("authority")
        .unwrap()
        .prepared
        .interfaces
        .capability("graph")
        .unwrap();
    let graph = GraphControlClient::new(graph_object, scope.context()).unwrap();
    graph.inspect().await.unwrap().unwrap();
    let child = graph.grant().await.unwrap().unwrap();
    let delegated =
        GraphControlClient::new(child.control.object, scope.context()).unwrap();
    assert!(delegated.inspect().await.unwrap().is_ok());
    let product_object = manager
        .records
        .borrow()
        .get("authority")
        .unwrap()
        .prepared
        .interfaces
        .capability("product")
        .unwrap();
    let product = composition_host::product::ProductControlClient::new(
        product_object,
        scope.context(),
    )
    .unwrap();
    assert!(product.services().await.unwrap().iter().any(|entry| {
        entry.contract.interface.key() == "app.late_authority/v1"
            && entry.provider.is_some()
    }));
    let Wire::Object(opened) =
        product.open("app.late_authority/v1".into()).await.unwrap()
    else {
        panic!("product.open必须返回实际服务对象");
    };
    assert!(matches!(
        opened.invoke(&scope.context(), "ping", vec![]).await.unwrap(),
        Wire::String(value) if value == "live"
    ));

    // 撤销不卸载、不中断清理，不重激活任何旧工厂；转交对象及子授权立即拒绝
    manager.revoke_full_product("authority").await.unwrap();
    assert_eq!(
        app.provider("app.late_authority/v1")
            .await
            .unwrap()
            .unwrap(),
        original
    );
    assert!(matches!(
        service.invoke(&scope.context(), "ping", vec![]).await,
        Err(composition_compat::Error::CapabilityRevoked)
    ));
    assert!(matches!(
        graph.inspect().await,
        Err(composition_compat::Error::CapabilityRevoked)
    ));
    assert!(matches!(
        delegated.inspect().await,
        Err(composition_compat::Error::CapabilityRevoked)
    ));
    assert!(matches!(
        product.services().await,
        Err(composition_compat::Error::CapabilityRevoked)
    ));
    assert!(matches!(
        opened.invoke(&scope.context(), "ping", vec![]).await,
        Err(composition_compat::Error::CapabilityRevoked)
    ));
    let mut reopened = trust::TrustStore::open(trust).unwrap();
    assert!(
        reopened
            .grant(Some(&manifest), "authority")
            .unwrap()
            .is_none()
    );
    assert!(manager.reload("authority").await.is_err());
    scope.close().await.unwrap();
    manager.unload("authority").await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}

#[test]
fn ancestor_revoke_is_transitive_and_cannot_be_reset_by_delegation() {
    let parent = CapabilityGrant::default();
    let child = parent.delegate().unwrap();
    let grandchild = child.delegate().unwrap();
    parent.revoke();
    assert_eq!(
        grandchild.check(),
        Err(composition_compat::Error::CapabilityRevoked)
    );
    assert!(child.delegate().is_err());
}
