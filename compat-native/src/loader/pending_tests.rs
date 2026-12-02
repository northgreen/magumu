//! Pending 等待策略及取消观察后回调、回执的真实排空。
use super::*;

#[test]
fn consecutive_pending_converges_to_bounded_wait() {
    let mut wait = PendingWait::new();
    let delays: Vec<_> = (0..10)
        .map(|_| wait.observe(&Response::Pending {}).as_millis())
        .collect();
    assert_eq!(delays, [1, 2, 4, 8, 16, 32, 32, 32, 32, 32]);
    // 长请求稳定后，十秒内最多约 313 次轮询，而非每毫秒一次。
    for _ in 0..313 {
        assert_eq!(wait.observe(&Response::Pending {}).as_millis(), 32);
    }
}

#[test]
fn host_progress_and_new_requests_restore_short_wait() {
    let mut wait = PendingWait::new();
    for _ in 0..12 {
        wait.observe(&Response::Pending {});
    }
    let host_call = Response::HostCall {
        target: 0,
        method: "$sleep".into(),
        arguments: vec![Wire::Unsigned(1)],
    };
    assert_eq!(wait.observe(&host_call), std::time::Duration::ZERO);
    // Resume 后仍 Pending 时重新从 1ms 开始。
    assert_eq!(wait.observe(&Response::Pending {}).as_millis(), 1);
    assert_eq!(wait.observe(&Response::Pending {}).as_millis(), 2);
    // 另一个请求（包括 Undo）拥有独立等待状态。
    assert_eq!(
        PendingWait::new()
            .observe(&Response::Pending {})
            .as_millis(),
        1,
    );
}

#[cfg(unix)]
mod cancellation {
    use super::*;
    use composition_host::Application;
    use std::time::Duration;

    #[derive(Default)]
    struct Observed {
        polls: Cell<usize>,
        resumed: Cell<bool>,
        completed: Cell<bool>,
        cleaned: Cell<bool>,
    }

    unsafe extern "C" fn create() -> *mut c_void {
        std::ptr::null_mut()
    }

    unsafe extern "C" fn destroy(state: *mut c_void) {
        // SAFETY: session 唯一拥有这个 Box，析构在最后代码租约之后。
        drop(unsafe { Box::from_raw(state.cast::<Rc<Observed>>()) });
    }

    unsafe extern "C" fn step(
        state: *mut c_void,
        input: *const u8,
        length: usize,
        writer: Writer,
        user: *mut c_void,
    ) -> i32 {
        // SAFETY: 测试 Session 保持 state 及本次输入存活。
        let observed = unsafe { &*state.cast::<Rc<Observed>>() };
        let bytes = unsafe { std::slice::from_raw_parts(input, length) };
        let request: Request = crate::codec::decode(bytes).unwrap();
        let response = match request {
            Request::Start { .. } => Response::Pending {},
            Request::Poll { .. } if !observed.resumed.get() => {
                let polls = observed.polls.get() + 1;
                observed.polls.set(polls);
                if polls < 9 {
                    Response::Pending {}
                } else {
                    Response::HostCall {
                        target: 1,
                        method: "$call".into(),
                        arguments: vec![Wire::Null],
                    }
                }
            }
            Request::Resume { result, .. } => {
                assert_eq!(result.unwrap(), Wire::Null);
                observed.resumed.set(true);
                Response::Pending {}
            }
            Request::Poll { .. } => {
                observed.completed.set(true);
                Response::Complete {
                    result: Ok(Wire::Null),
                    receipt: Some(1),
                }
            }
            Request::Undo { receipt: 1, .. } => {
                observed.cleaned.set(true);
                Response::Complete {
                    result: Ok(Wire::Null),
                    receipt: None,
                }
            }
            _ => panic!("意外测试请求: {request:?}"),
        };
        let output = crate::codec::encode(&response).unwrap();
        // SAFETY: writer 只在本次同步调用中借用完整输出。
        unsafe { writer(user, output.as_ptr(), output.len()) };
        0
    }

    fn session(observed: Rc<Observed>) -> Rc<Session> {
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
                    // 本测试的 ABI 函数属于当前可执行映像。
                    _library: Arc::new(
                        libloading::os::unix::Library::this().into(),
                    ),
                    artifact: None,
                    api: &API,
                }),
                state: Box::into_raw(Box::new(observed)).cast(),
            },
            next: Cell::new(2),
            fault: RefCell::default(),
        })
    }

    #[test]
    fn cancellation_at_max_wait_drains_host_callback_and_receipt() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(async {
                let app = Application::new();
                app.start().await.unwrap();
                let caller_scope =
                    app.scope_root("pending", vec![]).await.unwrap();
                let caller = caller_scope.context();
                let observed = Rc::new(Observed::default());
                let session = session(observed.clone());
                let callbacks = Rc::new(Cell::new(0));
                let seen = callbacks.clone();
                let callback = app
                    .executor()
                    .endpoint(move |_, _| {
                        seen.set(seen.get() + 1);
                        Box::pin(async { Ok(Effect::read(Value::Null)) })
                    })
                    .unwrap();
                session
                    .scope
                    .borrow_mut()
                    .handles
                    .insert(1, Value::Handle(callback));
                let executor = app.executor();
                let module = session.clone();
                let endpoint = executor
                    .clone()
                    .endpoint(move |context, _| {
                        Box::pin(module.clone().run(
                            context.clone(),
                            Request::Start {
                                request: 1,
                                target: 0,
                                method: "pending".into(),
                                arguments: vec![],
                            },
                            module.scope.clone(),
                            executor.clone(),
                            context.core_owner(),
                        ))
                    })
                    .unwrap();
                {
                    let call = caller.invoke(endpoint, Value::Null);
                    tokio::pin!(call);
                    tokio::select! {
                        result = &mut call => {
                            panic!("等待阶段提前完成: {result:?}");
                        }
                        _ = async {
                            while observed.polls.get() < 7 {
                                tokio::time::sleep(
                                    Duration::from_millis(1),
                                ).await;
                            }
                        } => {}
                    }
                    // 此处撤销观察，执行和回执仍归真实 core 作用域。
                }
                assert_eq!(callbacks.get(), 0);
                // 观察取消后保持授权作用域有效，实际回调仍须执行。
                tokio::time::timeout(Duration::from_secs(2), async {
                    while !observed.completed.get() {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                })
                .await
                .unwrap();
                drop(caller);
                tokio::time::timeout(
                    Duration::from_secs(2),
                    caller_scope.close(),
                )
                .await
                .unwrap()
                .unwrap();
                assert_eq!(observed.polls.get(), 9);
                assert!(observed.resumed.get());
                assert_eq!(callbacks.get(), 1);
                assert!(observed.cleaned.get());
                assert!(session.fault.borrow().is_none());
                // 测试手工委托的能力在已完成的作用域排空后释放。
                session.scope.borrow_mut().handles.clear();
                drop(session);
                app.shutdown().await.unwrap();
            }));
    }
}
