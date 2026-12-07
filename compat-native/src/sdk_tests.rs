//! 经真实二进制 codec 验证 SDK 回调、恢复及逆操作状态顺序
use super::*;
use composition_compat::InterfaceId;
use std::ffi::c_void;

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(128))]

    #[test]
    fn public_encode_error_roundtrips_portable_business_errors(
        detail in proptest::collection::vec(proptest::prelude::any::<char>(), 0..128),
        path in proptest::collection::vec(proptest::prelude::any::<char>(), 0..64),
    ) {
        use composition_compat::Error;
        let detail: String = detail.into_iter().collect();
        let path: String = path.into_iter().collect();
        let errors = [
            Error::Closed,
            Error::CapabilityRevoked,
            Error::Script(detail.clone()),
            Error::InvalidDefinition(detail.clone()),
            Error::InvalidOperation(detail.clone()),
            Error::UnknownMethod(detail.clone()),
            Error::UnknownInterface(detail.clone()),
            Error::ContractMismatch(detail.clone()),
            Error::InvalidContract(detail.clone()),
            Error::Duplicate(detail.clone()),
            Error::InvalidValue { path, expected: detail },
        ];
        for error in errors {
            let encoded = crate::sdk::encode_error(error.clone());
            proptest::prop_assert_eq!(crate::shared::error::decode(encoded), error);
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn resume_wakes_localset_worker_awaiting_host_reply() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut sdk =
                Module::new(module().contract.clone(), |host, _, _| {
                    Box::pin(async move {
                        let task = tokio::task::spawn_local(async move {
                            host.call(0, "audit.begin", vec![]).await
                        });
                        let value =
                            task.await.map_err(|error| error.to_string())??;
                        Ok(NativeEffect::read(value))
                    })
                });
            assert!(matches!(
                sdk.step(start(1, "worker")),
                Response::Pending {}
            ));
            tokio::task::yield_now().await;
            assert!(matches!(
                sdk.step(Request::Poll { request: 1 }),
                Response::HostCall { .. }
            ));
            let mut response = sdk.step(Request::Resume {
                request: 1,
                result: Ok(Wire::Unsigned(42)),
            });
            for _ in 0..10 {
                if matches!(response, Response::Complete { .. }) {
                    break;
                }
                tokio::task::yield_now().await;
                response = sdk.step(Request::Poll { request: 1 });
            }
            assert!(matches!(
                response,
                Response::Complete {
                    result: Ok(Wire::Unsigned(42)),
                    ..
                }
            ));
        })
        .await;
}

/// 输出转换失败仍保留业务清理责任的真实 portable 服务
struct InvalidExport(Rc<std::cell::Cell<usize>>);
#[composition_compat::component_interface(
    namespace = "test",
    name = "invalid_export",
    version = 1,
    portable
)]
impl InvalidExport {
    /// 先编码回调再遇到 NaN，覆盖部分编码的失败边界
    pub fn invalid(
        &self,
        context: composition_compat::portable::CallContext,
    ) -> composition_compat::Result<composition_compat::portable::Callback>
    {
        use composition_compat::{
            ComponentValue, Value,
            portable::{CallEffect, Callback},
        };
        let cleaned = self.0.clone();
        Callback::publish(&context, move |context, input| {
            let cleaned = cleaned.clone();
            Box::pin(async move {
                let callback = Callback::publish(&context, |_, value| {
                    Box::pin(async move { Ok(CallEffect::read(value)) })
                })?;
                Ok(CallEffect {
                    value: Ok(Value::List(vec![
                        callback.into_value()?,
                        if matches!(input, Value::Bool(true)) {
                            Value::String(
                                "a".repeat(crate::codec::MAX_STRING_BYTES + 1),
                            )
                        } else {
                            Value::Float(f64::NAN)
                        },
                    ])),
                    undo: Some(Box::new(move |_| {
                        Box::pin(async move {
                            cleaned.set(cleaned.get() + 1);
                            Ok(())
                        })
                    })),
                })
            })
        })
    }
}

#[test]
fn full_response_encoding_failure_rolls_back_exports_not_undo() {
    let cleaned = Rc::new(std::cell::Cell::new(0));
    let mut module =
        Module::from_shared(Rc::new(InvalidExport(cleaned.clone())));
    let Response::Complete {
        result: Ok(Wire::Guest(cap)),
        ..
    } = exchange(&mut module, start(1, "invalid"))
    else {
        panic!("published callback")
    };
    let output = module.step(Request::Start {
        request: 2,
        target: cap.id,
        method: "$call".into(),
        arguments: vec![Wire::Bool(true)],
    });
    let Response::Complete {
        result: Ok(_),
        receipt: Some(receipt),
    } = &output
    else {
        panic!("successful semantic encoding must retain undo")
    };
    let receipt = *receipt;
    assert!(matches!(
        module.encode_response(&output),
        Err(crate::codec::CodecError::Limit(_))
    ));
    assert_eq!(module.undos.len(), 1);
    exchange(&mut module, Request::Release { target: cap.id });
    exchange(&mut module, Request::Describe {});
    assert_eq!(module.objects.borrow().len(), 1);
    assert!(module.targets.borrow().local.is_empty());
    assert!(module.targets.borrow().exported.is_empty());
    assert!(matches!(
        exchange(
            &mut module,
            Request::Undo {
                request: 3,
                receipt
            }
        ),
        Response::Complete {
            result: Ok(Wire::Null),
            receipt: None
        }
    ));
    assert_eq!(cleaned.get(), 1);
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
    assert_eq!(cleaned.get(), 1);
}

#[test]
fn failed_shared_export_rolls_back_and_preserves_inverse_once() {
    let cleaned = Rc::new(std::cell::Cell::new(0));
    let mut module =
        Module::from_shared(Rc::new(InvalidExport(cleaned.clone())));
    for round in 0..4 {
        let Response::Complete {
            result: Ok(Wire::Guest(cap)),
            ..
        } = exchange(&mut module, start(round * 4 + 1, "invalid"))
        else {
            panic!("published portable callback")
        };
        let Response::Complete {
            result: Err(error),
            receipt: Some(receipt),
        } = exchange(
            &mut module,
            Request::Start {
                request: round * 4 + 2,
                target: cap.id,
                method: "$call".into(),
                arguments: vec![Wire::Null],
            },
        )
        else {
            panic!("explicit encoding error and undo required");
        };
        assert_eq!(
            crate::shared::error::decode(error),
            composition_compat::Error::ValueType("remote value")
        );
        exchange(&mut module, Request::Release { target: cap.id });
        exchange(&mut module, Request::Describe {});
        assert_eq!(module.objects.borrow().len(), 1, "only root remains");
        assert!(module.targets.borrow().local.is_empty());
        assert!(module.targets.borrow().exported.is_empty());
        assert!(matches!(
            exchange(
                &mut module,
                Request::Undo {
                    request: round * 4 + 3,
                    receipt,
                }
            ),
            Response::Complete {
                result: Ok(Wire::Null),
                receipt: None
            }
        ));
        assert_failure(
            exchange(
                &mut module,
                Request::Undo {
                    request: round * 4 + 4,
                    receipt,
                },
            ),
            "未知或已消费回执",
        );
        assert_eq!(cleaned.get(), (round + 1) as usize);
    }
}

#[test]
fn cancelled_queued_shared_call_does_not_export_arguments() {
    use composition_compat::{
        ComponentValue,
        portable::{CallEffect, Callback},
    };
    let mut module = module();
    let host = Host(
        Rc::default(),
        module.objects.clone(),
        module.domain,
        module.targets.clone(),
    );
    let context = host.call_context();
    let target = Callback::from_value(composition_compat::Value::Transport(
        composition_compat::portable::TransportCapability::new(
            host.domain(),
            99,
            false,
            None,
        ),
    ))
    .unwrap();
    let callback = Callback::publish(&context, |_, value| {
        Box::pin(async move { Ok(CallEffect::read(value)) })
    })
    .unwrap();
    let mut first = Box::pin(target.call::<_, ()>(&context, ()));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(first.as_mut().poll(&mut cx).is_pending());
    // 第一调用已占用共享通道；第二调用完成编码后在同一锁排队。
    let mut queued = Box::pin(target.call::<_, ()>(&context, callback));
    assert!(queued.as_mut().poll(&mut cx).is_pending());
    drop(queued);
    exchange(&mut module, Request::Describe {});
    assert_eq!(module.objects.borrow().len(), 1, "queued callback leaked");
    assert!(module.targets.borrow().local.is_empty());
    assert!(module.targets.borrow().exported.is_empty());
    drop(first);
}

#[test]
fn later_argument_encoding_failure_rolls_back_the_entire_batch() {
    use composition_compat::{
        ComponentValue, Error, Value,
        portable::{CallEffect, Callback, TransportCapability},
    };
    let mut module = module();
    let host = Host(
        Rc::default(),
        module.objects.clone(),
        module.domain,
        module.targets.clone(),
    );
    let context = host.call_context();
    let callback = Callback::publish(&context, |_, value| {
        Box::pin(async move { Ok(CallEffect::read(value)) })
    })
    .unwrap();
    let mut call = Box::pin(context.invoke(
        Value::Transport(TransportCapability::new(
            host.domain(),
            99,
            false,
            None,
        )),
        "multiple",
        vec![callback.into_value().unwrap(), Value::Float(f64::NAN)],
    ));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(matches!(
        call.as_mut().poll(&mut cx),
        Poll::Ready(Err(Error::ValueType("finite float")))
    ));
    drop(call);
    assert!(!host.0.borrow().busy);
    assert!(host.0.borrow().pending.is_none());
    exchange(&mut module, Request::Describe {});
    assert_eq!(module.objects.borrow().len(), 1);
    assert!(module.targets.borrow().local.is_empty());
    assert!(module.targets.borrow().exported.is_empty());
}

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
                    let result = host
                        .call(8, "$call", vec![Wire::Integer(i64::MIN)])
                        .await?;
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
    let bytes = module.encode_response(&output).unwrap();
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

#[test]
fn shared_local_callback_survives_host_release_until_local_drop() {
    use composition_compat::{
        ComponentValue, Value,
        portable::{CallEffect, Callback},
    };
    let retained = Rc::new(RefCell::new(None));
    let captured = retained.clone();
    let mut module =
        Module::new(module().contract.clone(), move |host, _, _| {
            let captured = captured.clone();
            Box::pin(async move {
                let callback =
                    Callback::publish(&host.call_context(), |_, value| {
                        Box::pin(async move { Ok(CallEffect::read(value)) })
                    })
                    .unwrap();
                let value = callback.clone().into_value().unwrap();
                let Value::Transport(cap) = value else {
                    panic!("module callback");
                };
                let (target, _) = cap.target(host.domain()).unwrap();
                *captured.borrow_mut() = Some(callback);
                Ok(NativeEffect::read(Wire::Unsigned(target)))
            })
        });
    let Response::Complete {
        result: Ok(Wire::Unsigned(target)),
        ..
    } = exchange(&mut module, start(1, "publish"))
    else {
        panic!("published target");
    };
    // Release结束宿主视图；模块本地引用仍保活同一目标。
    assert!(matches!(
        exchange(&mut module, Request::Release { target }),
        Response::Released {}
    ));
    for request in [2, 3] {
        let response = exchange(
            &mut module,
            Request::Start {
                request,
                target,
                method: "$call".into(),
                arguments: vec![Wire::Unsigned(request)],
            },
        );
        assert!(
            matches!(response, Response::Complete {
            result: Ok(Wire::Unsigned(value)), ..
        } if value == request),
            "local callback lost: {response:?}"
        );
    }
    retained.borrow_mut().take();
    exchange(&mut module, Request::Describe {});
    assert!(!module.objects.borrow().contains_key(&target));
}

#[test]
fn abandoned_shared_capabilities_are_collected_at_the_next_step() {
    use composition_compat::{
        Value,
        portable::{CallEffect, Callback},
    };
    let contract = module().contract.clone();
    let mut object_contract = contract.clone();
    object_contract.methods.insert(
        "read".into(),
        composition_compat::Method {
            arguments: vec![],
            output: composition_compat::Shape::Null,
        },
    );
    let mut module = Module::new(contract, move |host, _, _| {
        let object_contract = object_contract.clone();
        Box::pin(async move {
            let context = host.call_context();
            let callback = Callback::publish(&context, |_, value| {
                Box::pin(async move { Ok(CallEffect::read(value)) })
            })
            .unwrap();
            let object = context
                .publish_handler(
                    object_contract,
                    Rc::new(|_, _, _| {
                        Box::pin(async { Ok(CallEffect::read(Value::Null)) })
                    }),
                )
                .unwrap();
            drop((callback, object));
            Ok(NativeEffect::read(Wire::Null))
        })
    });
    for request in 1..=256 {
        assert!(matches!(
            exchange(&mut module, start(request, "abandon")),
            Response::Complete {
                result: Ok(Wire::Null),
                ..
            }
        ));
        exchange(&mut module, Request::Describe {});
        assert_eq!(module.objects.borrow().len(), 1, "only root remains");
        assert!(module.targets.borrow().local.is_empty());
        assert!(module.targets.borrow().exported.is_empty());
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
fn duplicate_undo_request_does_not_consume_receipt_and_root_cannot_be_released()
{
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
                    undo: Some(Box::new(|_| {
                        Box::pin(async { Ok(Wire::Null) })
                    })),
                })
            })
        }),
    );
    let bytes = crate::codec::encode(&start(1, "effect")).unwrap();
    let mut writes = 0usize;
    unsafe extern "C" fn count_writer(
        user: *mut c_void,
        _: *const u8,
        _: usize,
    ) {
        // SAFETY: the test passes a pointer to its own usize via the ABI
        // user slot; the callback is only invoked with that same pointer.
        unsafe { *user.cast::<usize>() += 1 };
    }
    // SAFETY: module and writes are live test-owned values; bytes is a
    // valid slice and count_writer has the ABI signature step expects.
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
