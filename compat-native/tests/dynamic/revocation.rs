//! 固定宿主加载未知原生模块，撤权必须阻止已转交对象进入动态代码
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub async fn check(path: &std::path::Path) {
    let library = unsafe { NativeLibrary::open_versioned(path) }.unwrap();
    let live = Arc::new(AtomicBool::new(true));
    let marker = live.clone();
    let grant = CapabilityGrant::checked(move || {
        if marker.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(Error::CapabilityRevoked)
        }
    })
    .unwrap();
    let interfaces = Interfaces::default();
    let name = interfaces
        .declare_contract(library.contract().clone())
        .unwrap();
    let executor = LocalExecutor::new();
    let mut loader =
        Loader::new(executor.clone(), interfaces.guarded(grant).unwrap());
    loader.backend("native-dynamic", library.clone()).unwrap();
    let runtime = Runtime::new_local();
    runtime
        .insert(
            loader
                .load(definition("guarded-native", vec![], vec![name.clone()]))
                .unwrap(),
            View::default(),
        )
        .await
        .unwrap();
    let saved = Rc::new(RefCell::new(None));
    let slot = saved.clone();
    let client = loader
        .native(
            definition("guarded-client", vec![name.clone()], vec![]),
            move |ctx, _| {
                let (slot, name) = (slot.clone(), name.clone());
                Box::pin(async move {
                    let object = ctx.require_object(&name).await?;
                    let root = object.invoke(&ctx, "root", vec![]).await?;
                    *slot.borrow_mut() = Some((ctx, object, root));
                    Ok(Effect::read(Value::Null))
                })
            },
        )
        .unwrap();
    runtime.insert(client, View::default()).await.unwrap();
    runtime.settle().await.unwrap();
    let (context, object, root) = saved.borrow().clone().unwrap();
    let Value::Object(root) = root else {
        panic!("原生root必须为Object");
    };
    object.invoke(&context, "count", vec![]).await.unwrap();
    let independent_loader =
        Loader::new(executor.clone(), Interfaces::default());
    let independent =
        scenarios::independent_context(&runtime, &independent_loader).await;
    live.store(false, Ordering::Release);
    assert!(matches!(
        object.invoke(&independent, "count", vec![]).await,
        Err(Error::CapabilityRevoked)
    ));
    assert!(matches!(
        root.invoke(&independent, "count", vec![]).await,
        Err(Error::CapabilityRevoked)
    ));
    // 原子撤权一旦观察到即永久失效，外部检查源恢复也不能复活旧句柄
    live.store(true, Ordering::Release);
    assert!(matches!(
        object.invoke(&independent, "count", vec![]).await,
        Err(Error::CapabilityRevoked)
    ));
    runtime.shutdown().await.unwrap();
    saved.borrow_mut().take();
    drop(root);
    drop(object);
    drop(loader);
    executor.close().await.unwrap();
    assert_eq!(library.live_instances(), 0);
    assert!(library.try_close().is_ok());
}
