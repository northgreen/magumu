use composition_compat::{Contract, InterfaceId, Method, Shape};
use composition_native::{
    Wire, abi,
    sdk::{self, Module, NativeEffect},
};
use proptest::prelude::*;
use std::{collections::BTreeMap, ffi::c_void};
fn module() -> Module {
    Module::new(
        Contract {
            interface: InterfaceId {
                namespace: "test".into(),
                name: "abi".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "panic".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            )]),
        },
        |_, method, _| {
            Box::pin(async move {
                if method == "panic" {
                    panic!("模块内部panic");
                }
                Ok(NativeEffect::read(Wire::Null))
            })
        },
    )
}
composition_native::export_module!(module);
unsafe extern "C" fn copy(user: *mut c_void, bytes: *const u8, length: usize) {
    unsafe {
        (&mut *user.cast::<Vec<u8>>())
            .extend_from_slice(std::slice::from_raw_parts(bytes, length));
    }
}
#[test]
fn malformed_requests_and_panics_do_not_cross_the_c_abi() {
    let api = unsafe { &*composition_module_v2() };
    assert_eq!(api.version, abi::ABI_VERSION);
    let state = unsafe { (api.create)() };
    assert!(!state.is_null());
    let mut out = Vec::<u8>::new();
    let invalid = b"not-json";
    assert_eq!(
        unsafe {
            (api.step)(
                state,
                invalid.as_ptr(),
                invalid.len(),
                copy,
                (&mut out as *mut Vec<u8>).cast(),
            )
        },
        -2
    );
    let panic = composition_native::codec::encode(&serde_json::json!({
        "operation": "Start",
        "request": 1,
        "target": 0,
        "method": "panic",
        "arguments": []
    }))
    .unwrap();
    assert_eq!(
        unsafe {
            (api.step)(
                state,
                panic.as_ptr(),
                panic.len(),
                copy,
                (&mut out as *mut Vec<u8>).cast(),
            )
        },
        -4
    );
    assert!(out.is_empty());
    unsafe { (api.destroy)(state) };
}
#[test]
fn description_bytes_are_copied_before_module_storage_is_released() {
    let api = unsafe { &*composition_module_v2() };
    let state = unsafe { (api.create)() };
    // Independently specified MessagePack [2, {operation: Describe}].
    let input = b"\x92\x02\x81\xa9operation\xa8Describe";
    let mut out = Vec::<u8>::new();
    assert_eq!(
        unsafe {
            sdk::step(
                state,
                input.as_ptr(),
                input.len(),
                copy,
                (&mut out as *mut Vec<u8>).cast(),
            )
        },
        0
    );
    unsafe { (api.destroy)(state) };
    // Independent MessagePack inspector: Value is not a typed ABI root.
    assert_eq!(&out[..2], &[0x92, 0x02]);
    let response: serde_json::Value = rmp_serde::from_slice(&out[2..]).unwrap();
    assert_eq!(response["contract"]["interface"]["name"], "abi");
}

proptest! {
    #[test]
    fn arbitrary_invalid_requests_do_not_cross_abi(
        bytes in proptest::collection::vec(any::<u8>(), 0..4096),
    ) {
        let api = unsafe { &*composition_module_v2() };
        let state = unsafe { (api.create)() };
        assert!(!state.is_null());
        let mut out = Vec::<u8>::new();
        // reserved MessagePack 字节保证非法；任意后缀仍在 ABI 边界验证。
        let mut frame = vec![0x92, 2, 0xc1];
        frame.extend(bytes);
        let code = unsafe {
            (api.step)(state, frame.as_ptr(), frame.len(), copy,
                (&mut out as *mut Vec<u8>).cast())
        };
        unsafe { (api.destroy)(state) };
        prop_assert_eq!(code, -2);
        prop_assert!(out.is_empty());
    }
}
