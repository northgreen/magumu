//! 经真实二进制 codec 验证 SDK 回调、恢复及逆操作状态顺序
use super::*;
use composition_compat::InterfaceId;

fn module() -> Module {
    Module::new(
        Contract {
            interface: InterfaceId {
                namespace: "test".into(),
                name: "state".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::new(),
        },
        |host, method, _| {
            Box::pin(async move {
                if method == "callback" {
                    let result = host.call(8, "$call", vec![Wire::Integer(i64::MIN)]).await?;
                    return Ok(NativeEffect::read(result));
                }
                if method == "wait" {
                    return std::future::pending().await;
                }
                Ok(NativeEffect {
                    value: Ok(Wire::Unsigned(u64::MAX)),
                    undo: Some(Box::new(|_| {
                        Box::pin(async { Err("inverse failed".into()) })
                    })),
                })
            })
        },
    )
}

/// 每次状态迁移都经过真实二进制 codec，不能用直接构造响应替代协议往返
fn exchange(module: &mut Module, request: Request) -> Response {
    let input = crate::codec::encode(&request).unwrap();
    let output = module.step(crate::codec::decode(&input).unwrap());
    let bytes = crate::codec::encode(&output).unwrap();
    crate::codec::decode(&bytes).unwrap()
}

fn start(request: u64, method: &str) -> Request {
    Request::Start {
        request,
        target: 0,
        method: method.into(),
        arguments: vec![],
    }
}

fn assert_failure(response: Response, expected: &str) {
    assert!(matches!(
        response,
        Response::Complete {
            result: Err(error),
            receipt: None,
        } if error == expected
    ));
}

#[test]
fn binary_callback_resume_and_order_errors_are_explicit() {
    let mut module = module();
    let response = exchange(&mut module, start(1, "callback"));
    assert!(matches!(
        response,
        Response::HostCall {
            target: 8,
            arguments,
            ..
        } if matches!(arguments[..], [Wire::Integer(i64::MIN)])
    ));
    let response = exchange(
        &mut module,
        Request::Resume {
            request: 1,
            result: Ok(Wire::Bytes(vec![0, 255])),
        },
    );
    assert!(matches!(
        response,
        Response::Complete {
            result: Ok(Wire::Bytes(bytes)),
            receipt: None,
        } if bytes == [0, 255]
    ));
    assert_failure(
        exchange(
            &mut module,
            Request::Resume {
                request: 1,
                result: Ok(Wire::Null),
            },
        ),
        "未知恢复请求",
    );
    assert!(matches!(
        exchange(&mut module, start(2, "wait")),
        Response::Pending {}
    ));
    assert_failure(
        exchange(
            &mut module,
            Request::Resume {
                request: 2,
                result: Ok(Wire::Null),
            },
        ),
        "请求没有等待宿主回复",
    );
    assert_failure(exchange(&mut module, start(2, "wait")), "重复请求ID");
    assert!(matches!(
        exchange(&mut module, Request::Poll { request: 2 }),
        Response::Pending {}
    ));
}

#[test]
fn duplicate_undo_request_does_not_consume_receipt_and_root_cannot_be_released() {
    let mut module = module();
    assert!(matches!(
        exchange(&mut module, Request::Release { target: 0 }),
        Response::Released {}
    ));
    let response = exchange(&mut module, start(1, "effect"));
    let Response::Complete {
        result: Ok(Wire::Unsigned(u64::MAX)),
        receipt: Some(receipt),
    } = response
    else {
        panic!("missing receipt")
    };
    assert!(matches!(
        exchange(&mut module, start(2, "wait")),
        Response::Pending {}
    ));
    assert_failure(
        exchange(
            &mut module,
            Request::Undo {
                request: 2,
                receipt,
            },
        ),
        "重复请求ID",
    );
    assert_failure(
        exchange(
            &mut module,
            Request::Undo {
                request: 3,
                receipt,
            },
        ),
        "inverse failed",
    );
    assert_failure(
        exchange(
            &mut module,
            Request::Undo {
                request: 4,
                receipt,
            },
        ),
        "未知或已消费回执",
    );
}

#[test]
fn response_encoding_failure_keeps_registered_inverse() {
    let mut module = module();
    module.objects.borrow_mut().insert(
        0,
        Rc::new(|_, _, _| {
            Box::pin(async {
                Ok(NativeEffect {
                    value: Ok(Wire::Float(f64::NAN)),
                    undo: Some(Box::new(|_| Box::pin(async { Ok(Wire::Null) }))),
                })
            })
        }),
    );
    let bytes = crate::codec::encode(&start(1, "effect")).unwrap();
    let mut writes = 0usize;
    unsafe extern "C" fn count_writer(user: *mut c_void, _: *const u8, _: usize) {
        unsafe { *user.cast::<usize>() += 1 };
    }
    let code = unsafe {
        step(
            (&mut module as *mut Module).cast(),
            bytes.as_ptr(),
            bytes.len(),
            count_writer,
            (&mut writes as *mut usize).cast(),
        )
    };
    assert_eq!(code, -3);
    assert_eq!(writes, 0);
    assert_eq!(
        module.undos.len(),
        1,
        "encoding failure must not discard the inverse"
    );
}
