//! 逐个验证数值、能力、代次和清理故障，不把断言藏在装配闭包中。
use super::*;

pub async fn binary_and_capabilities(ctx: &GuestContext, object: &Object) {
    let input = Value::List(vec![
        Value::Integer(i64::MIN),
        Value::Integer(i64::MAX),
        Value::Unsigned(u64::MAX),
        Value::Bytes(vec![0, 128, 255]),
    ]);
    let Value::List(binary) =
        object.invoke(ctx, "binary", vec![input]).await.unwrap()
    else {
        panic!("binary list required")
    };
    assert!(matches!(binary[0], Value::Integer(i64::MIN)));
    assert!(matches!(binary[1], Value::Integer(i64::MAX)));
    assert!(matches!(binary[2], Value::Unsigned(u64::MAX)));
    assert!(
        matches!(&binary[3], Value::Bytes(bytes) if bytes == &[0, 128, 255])
    );
    assert!(matches!(
        object.invoke(ctx, "forged_host", vec![]).await,
        Err(Error::Closed)
    ));
    assert!(matches!(
        object.invoke(ctx, "changed_root", vec![]).await,
        Err(Error::ContractMismatch(_))
    ));
}

pub async fn dynamic_objects_and_effects(ctx: &GuestContext, object: &Object) {
    let Value::Object(fresh) = object
        .invoke(ctx, "make", vec![Value::String("runtime-created".into())])
        .await
        .unwrap()
    else {
        panic!("expected runtime-created object")
    };
    assert_eq!(
        fresh
            .invoke(ctx, "get", vec![])
            .await
            .unwrap()
            .string()
            .unwrap(),
        "runtime-created"
    );
    drop(fresh);
    assert!(
        matches!(
            object.invoke(ctx, "bad_output", vec![]).await,
            Err(Error::InvalidValue { .. })
        ),
        "输出失败仍必须保留模块逆操作"
    );
    assert_eq!(
        object
            .invoke(ctx, "deferred", vec![])
            .await
            .unwrap()
            .string()
            .unwrap(),
        "async-complete"
    );
}

pub async fn automatic_record(
    library: &NativeLibrary,
    executor: &LocalExecutor,
    ctx: &GuestContext,
) -> Object {
    let object = library.object(executor, ctx.clone()).unwrap();
    let type_name = library.contract().types.keys().next().unwrap().clone();
    let value = Value::Record {
        type_name,
        fields: composition_compat::ValueMap::from([
            ("label".into(), Value::String("automatic".into())),
            ("sequence".into(), Value::Unsigned(u64::MAX)),
        ]),
    };
    assert!(
        matches!(object.invoke(ctx, "echo", vec![value]).await.unwrap(),
        Value::Record { fields, .. } if matches!(fields["sequence"], Value::Unsigned(u64::MAX)))
    );
    object
}

async fn inspect_count(
    ctx: GuestContext,
    slot: Rc<RefCell<Option<Value>>>,
    name: String,
) -> Result<Effect> {
    let object = ctx.require_object(&name).await?;
    *slot.borrow_mut() = Some(object.invoke(&ctx, "count", vec![]).await?);
    Ok(Effect::read(Value::Null))
}

pub async fn assert_count_zero(
    runtime: &Runtime,
    loader: &Loader,
    name: String,
) {
    let inspect = Rc::new(RefCell::new(None));
    let slot = inspect.clone();
    let service = name.clone();
    let component = loader
        .native(definition("inspect", vec![name], vec![]), move |ctx, _| {
            Box::pin(inspect_count(ctx, slot.clone(), service.clone()))
        })
        .unwrap();
    runtime.insert(component, View::default()).await.unwrap();
    runtime.settle().await.unwrap();
    assert!(matches!(*inspect.borrow(), Some(Value::Unsigned(0))));
}

async fn save_context(
    ctx: GuestContext,
    slot: Rc<RefCell<Option<GuestContext>>>,
) -> Result<Effect> {
    *slot.borrow_mut() = Some(ctx);
    Ok(Effect::read(Value::Null))
}

pub async fn independent_context(
    runtime: &Runtime,
    loader: &Loader,
) -> GuestContext {
    let saved = Rc::new(RefCell::new(None));
    let slot = saved.clone();
    let component = loader
        .native(definition("independent", vec![], vec![]), move |ctx, _| {
            Box::pin(save_context(ctx, slot.clone()))
        })
        .unwrap();
    runtime.insert(component, View::default()).await.unwrap();
    runtime.settle().await.unwrap();
    saved.borrow().clone().unwrap()
}

pub async fn assert_stale(object: &Object, ctx: &GuestContext) {
    assert!(matches!(
        object.invoke(ctx, "count", vec![]).await,
        Err(Error::Core(composition_core::Error::StaleActivation))
    ));
}

async fn cause_cleanup_failure(
    ctx: GuestContext,
    library: NativeLibrary,
    executor: LocalExecutor,
) -> Result<Effect> {
    let object = library.object(&executor, ctx.clone())?;
    object.invoke(&ctx, "cleanup_fail", vec![]).await?;
    Ok(Effect::read(Value::Null))
}

pub async fn failed_cleanup_keeps_code(path: &std::path::Path) {
    let library = unsafe { NativeLibrary::open_versioned(path) }.unwrap();
    let executor = LocalExecutor::new();
    let loader = Loader::new(executor.clone(), Interfaces::default());
    let runtime = Runtime::new_local();
    let module = library.clone();
    let local = executor.clone();
    let component = loader
        .native(
            definition("faulty-cleanup", vec![], vec![]),
            move |ctx, _| {
                Box::pin(cause_cleanup_failure(
                    ctx,
                    module.clone(),
                    local.clone(),
                ))
            },
        )
        .unwrap();
    runtime.insert(component, View::default()).await.unwrap();
    runtime.settle().await.unwrap();
    assert!(matches!(
        runtime.shutdown().await,
        Err(composition_core::Error::Faulted(_))
    ));
    assert!(matches!(
        executor.close().await,
        Err(Error::ResidualEffects(_))
    ));
    assert!(library.live_instances() > 0);
    assert!(library.try_close().is_err(), "失败逆操作不能触发库卸载");
    assert_eq!(versioned_images(&std::env::temp_dir()), 1);
}

pub fn versioned_images(directory: &std::path::Path) -> usize {
    std::fs::read_dir(directory)
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("composition-module-")
        })
        .count()
}
