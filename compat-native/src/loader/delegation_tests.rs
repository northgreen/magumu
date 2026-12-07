//! ID 批次在拒绝、取消观察与正常回执之间的所有权边界
use super::*;
use composition_compat::CapabilityGrant;
use composition_host::Application;
use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Waker},
};

// 不执行 FFI 的表项单测；真实同实例 GuestLease 在集成测试中覆盖。
#[cfg(unix)]
fn session() -> Rc<Session> {
    unsafe extern "C" fn create() -> *mut c_void {
        std::ptr::null_mut()
    }
    unsafe extern "C" fn step(
        _: *mut c_void,
        _: *const u8,
        _: usize,
        _: Writer,
        _: *mut c_void,
    ) -> i32 {
        -99
    }
    unsafe extern "C" fn destroy(_: *mut c_void) {}
    static API: NativeApi = NativeApi {
        version: ABI_VERSION,
        create,
        step,
        destroy,
    };
    Rc::new(Session {
        scope: Rc::default(),
        objects: RefCell::default(),
        descriptors: RefCell::default(),
        transport: Transport::Local {
            code: Rc::new(LocalCode {
                _library: Arc::new(
                    libloading::os::unix::Library::this().into(),
                ),
                artifact: None,
                api: &API,
            }),
            state: std::ptr::null_mut(),
        },
        next: Cell::new(1),
        fault: RefCell::default(),
    })
}
async fn drain() {
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
}
#[test]
#[cfg(unix)]
fn rejected_receipt_removes_only_its_unaccepted_host_ids() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let scope = app.scope_root("reject", vec![]).await.unwrap();
            let session = session();
            session.scope.borrow_mut().handles.insert(0, Value::Null);
            let live = Arc::new(AtomicBool::new(true));
            let checked = live.clone();
            let grant = CapabilityGrant::checked(move || {
                if checked.load(Ordering::Acquire) {
                    Ok(())
                } else {
                    Err(Error::CapabilityRevoked)
                }
            })
            .unwrap();
            let caller = scope
                .context()
                .with_interfaces(app.interfaces().guarded(grant).unwrap());
            live.store(false, Ordering::Release);
            let endpoint = app
                .executor()
                .endpoint(|_, _| {
                    Box::pin(async { Ok(Effect::read(Value::Null)) })
                })
                .unwrap();
            let result = session
                .encode_delegated(
                    Value::Handle(endpoint),
                    &caller,
                    &session.scope,
                    &app.executor(),
                )
                .await;
            assert!(matches!(result, Err(Error::CapabilityRevoked)));
            drain().await;
            assert_eq!(
                session
                    .scope
                    .borrow()
                    .handles
                    .keys()
                    .copied()
                    .collect::<Vec<_>>(),
                vec![0]
            );
            assert!(session.fault.borrow().is_none());
            // endpoint 创建自身遭拒同样没有接收方；只移除本批新 ID。
            let closed = LocalExecutor::new();
            closed.close().await.unwrap();
            session.scope.borrow_mut().handles.insert(2, Value::Null);
            assert_eq!(
                session.retain_call_inputs(&caller, &closed, 1, 2).await,
                Err(Error::Closed)
            );
            assert_eq!(session.scope.borrow().handles.len(), 1);
            assert!(session.scope.borrow().handles.contains_key(&0));
            scope.close().await.unwrap();
            app.shutdown().await.unwrap();
        }));
}

#[test]
#[cfg(unix)]
fn cancelled_observer_keeps_accepted_ids_until_caller_cleanup() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let scope = app.scope_root("cancel", vec![]).await.unwrap();
            let session = session();
            let endpoint = app
                .executor()
                .endpoint(|_, _| {
                    Box::pin(async { Ok(Effect::read(Value::Null)) })
                })
                .unwrap();
            let caller = scope.context();
            let executor = app.executor();
            let mut call = Box::pin(session.encode_delegated(
                Value::Handle(endpoint),
                &caller,
                &session.scope,
                &executor,
            ));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(call.as_mut().poll(&mut cx).is_pending());
            drop(call);
            drain().await;
            assert_eq!(session.scope.borrow().handles.len(), 1);
            assert!(session.fault.borrow().is_none());
            scope.close().await.unwrap();
            drain().await;
            assert!(session.scope.borrow().handles.is_empty());
            app.shutdown().await.unwrap();
        }));
}
