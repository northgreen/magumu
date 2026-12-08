//! 迁移边界必须拒绝篡改快照、错误签发者和同源异契约连续性对象
use super::*;

#[derive(Clone, ComponentValue)]
#[component_value(name = "authority.test.snapshot", version = 1)]
struct State {
    runs: u64,
}

fn service(
    executor: &LocalExecutor,
    owner: GuestContext,
    name: &str,
) -> Object {
    let contract = Contract {
        interface: composition_compat::InterfaceId {
            namespace: "authority_test".into(),
            name: name.into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "ping".into(),
            composition_compat::Method {
                arguments: vec![],
                output: composition_compat::Shape::Null,
            },
        )]),
    };
    Object::export(executor, owner, contract, |_, _, _| {
        Box::pin(async { Err(Error::Closed) })
    })
    .unwrap()
}

#[tokio::test]
async fn typed_state_and_continuity_are_checked_at_both_boundaries() {
    tokio::task::LocalSet::new()
        .run_until(check_boundaries())
        .await;
}

async fn check_boundaries() {
    let app = Application::new();
    app.start().await.unwrap();
    let stable = app.scope_root("stable-state", vec![]).await.unwrap();
    let foreign = app.scope_root("foreign-state", vec![]).await.unwrap();
    let executor = app.executor();
    let source = service(&executor, stable.context(), "service");
    let authority = Authority::new_typed::<State, _>(vec![source], |_| {
        Box::pin(async { State { runs: 7 }.into_value() })
    })
    .unwrap();
    let control = authority
        .control(&executor, stable.context(), "test")
        .unwrap();
    let transfer = Transfer {
        authority: authority.clone(),
    };
    transfer.quiesce(0).unwrap();
    let original = transfer.export_state(stable.context()).await.unwrap();
    transfer.validate_state(original.clone()).unwrap();

    let mut tampered = original.clone();
    tampered.snapshot = Value::String("forged snapshot".into());
    assert!(transfer.validate_state(tampered.clone()).is_err());
    assert!(transfer.import_state(tampered).is_err());
    assert!(!authority.0.imported.get());

    let other = Authority::new_typed::<State, _>(
        vec![service(&executor, foreign.context(), "service")],
        |_| Box::pin(async { State { runs: 7 }.into_value() }),
    )
    .unwrap();
    let mut tampered = original.clone();
    tampered.continuity = Value::Object(
        other.control(&executor, foreign.context(), "test").unwrap(),
    );
    assert!(matches!(
        transfer.validate_state(tampered.clone()),
        Err(Error::ContractMismatch(_))
    ));
    assert!(matches!(
        transfer.import_state(tampered),
        Err(Error::ContractMismatch(_))
    ));

    let mut tampered = original.clone();
    tampered.continuity =
        Value::Object(service(&executor, stable.context(), "wrong_contract"));
    assert!(matches!(
        transfer.validate_state(tampered),
        Err(Error::ContractMismatch(_))
    ));
    let mut tampered = original.clone();
    tampered.continuity = Value::Null;
    assert!(matches!(
        transfer.validate_state(tampered),
        Err(Error::InvalidDefinition(_))
    ));
    transfer.import_state(original).unwrap();
    transfer.resume(0).unwrap();
    assert_eq!(transfer.status().unwrap().revision, 1);

    // 快照提供者本身返回错误结构时，导出边界也不能签发坏状态
    let invalid = Authority::new_typed::<State, _>(
        vec![service(&executor, stable.context(), "invalid")],
        |_| Box::pin(async { Ok(Value::Null) }),
    )
    .unwrap();
    invalid
        .control(&executor, stable.context(), "invalid")
        .unwrap();
    let invalid = Transfer { authority: invalid };
    invalid.quiesce(0).unwrap();
    assert!(invalid.export_state(stable.context()).await.is_err());
    drop(control);
    foreign.close().await.unwrap();
    stable.close().await.unwrap();
    app.shutdown().await.unwrap();
    assert_eq!(app.executor().live_endpoints(), 0);
}
