//! 有界递归生成器补充固定安全回归；缩减后的失败样本由 Proptest 保存。
use super::*;
use composition_compat::{Contract, InterfaceId, Method, Shape};
use proptest::prelude::*;

// 仅用于测试的逐类型相等：不经编码器比较，Float 连同正负零位模式保留。
// 生成器只产生有限浮点，不给 NaN 定义协议相等语义。
impl PartialEq for Wire {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Integer(a), Self::Integer(b)) => a == b,
            (Self::Unsigned(a), Self::Unsigned(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a.to_bits() == b.to_bits(),
            (Self::String(a), Self::String(b)) => a == b,
            (Self::Bytes(a), Self::Bytes(b)) => a == b,
            (Self::List(a), Self::List(b)) => a == b,
            (Self::Map(a), Self::Map(b)) => a == b,
            (
                Self::Record {
                    type_name: a,
                    fields: af,
                },
                Self::Record {
                    type_name: b,
                    fields: bf,
                },
            ) => a == b && af == bf,
            (
                Self::Variant {
                    type_name: a,
                    case: ac,
                    value: av,
                },
                Self::Variant {
                    type_name: b,
                    case: bc,
                    value: bv,
                },
            ) => a == b && ac == bc && av == bv,
            (Self::Host(a), Self::Host(b)) => a == b,
            (Self::Guest(a), Self::Guest(b)) => a == b,
            _ => false,
        }
    }
}

fn contract() -> BoxedStrategy<Contract> {
    let shape = prop_oneof![
        Just(Shape::Dynamic),
        Just(Shape::Null),
        Just(Shape::Bool),
        Just(Shape::String),
        Just(Shape::Bytes),
        Just(Shape::Callable),
        "[a-z]{1,8}".prop_map(Shape::Ref),
        any::<u32>().prop_map(|major| Shape::Object(InterfaceId {
            namespace: "property".into(),
            name: "nested".into(),
            major,
        })),
        (
            any::<bool>(),
            prop_oneof![Just(8u8), Just(16), Just(32), Just(64)]
        )
            .prop_map(|(signed, bits)| Shape::Integer { signed, bits }),
        prop_oneof![Just(32u8), Just(64)]
            .prop_map(|bits| Shape::Float { bits }),
    ]
    .prop_recursive(3, 48, 4, |inner| {
        prop_oneof![
            inner.clone().prop_map(|shape| Shape::List(Box::new(shape))),
            inner.clone().prop_map(|shape| Shape::Map(Box::new(shape))),
            proptest::collection::vec(inner.clone(), 0..4)
                .prop_map(Shape::Tuple),
            proptest::collection::btree_map("[a-z]{1,8}", inner.clone(), 0..4)
                .prop_map(Shape::Record),
            proptest::collection::btree_map("[a-z]{1,8}", inner, 0..4)
                .prop_map(Shape::Variant),
        ]
    });
    (
        any::<u32>(),
        shape.clone(),
        proptest::collection::btree_map("[a-z]{1,8}", shape, 0..4),
    )
        .prop_map(|(major, output, types)| Contract {
            interface: InterfaceId {
                namespace: "property".into(),
                name: "object".into(),
                major,
            },
            types,
            methods: BTreeMap::from([(
                "method".into(),
                Method {
                    arguments: vec![output.clone()],
                    output,
                },
            )]),
        })
        .boxed()
}

fn wire() -> BoxedStrategy<Wire> {
    let leaf = prop_oneof![
        Just(Wire::Null),
        any::<bool>().prop_map(Wire::Bool),
        any::<i64>().prop_map(Wire::Integer),
        any::<u64>().prop_map(Wire::Unsigned),
        // 位生成覆盖次正规数和极值，显式提高正负零的命中率。
        prop_oneof![
            Just(0.0f64),
            Just(-0.0f64),
            any::<u64>()
                .prop_map(f64::from_bits)
                .prop_filter("仅有限浮点", |value| value.is_finite()),
        ]
        .prop_map(Wire::Float),
        ".{0,32}".prop_map(Wire::String),
        proptest::collection::vec(any::<u8>(), 0..64).prop_map(Wire::Bytes),
        any::<u64>()
            .prop_map(|id| Wire::Host(Capability { id, contract: None })),
        any::<u64>()
            .prop_map(|id| Wire::Guest(Capability { id, contract: None })),
        (any::<u64>(), contract()).prop_map(|(id, contract)| Wire::Host(
            Capability {
                id,
                contract: Some(contract),
            }
        )),
        (any::<u64>(), contract()).prop_map(|(id, contract)| Wire::Guest(
            Capability {
                id,
                contract: Some(contract),
            }
        )),
    ];
    leaf.prop_recursive(4, 96, 6, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..6).prop_map(Wire::List),
            proptest::collection::btree_map("[a-z]{1,8}", inner.clone(), 0..6)
                .prop_map(Wire::Map),
            proptest::collection::btree_map("[a-z]{1,8}", inner.clone(), 0..6)
                .prop_map(|fields| {
                    Wire::Record {
                        type_name: "Record/v2".into(),
                        fields,
                    }
                }),
            inner.prop_map(|value| Wire::Variant {
                type_name: "Variant/v2".into(),
                case: "Some".into(),
                value: Box::new(value),
            }),
        ]
    })
    .boxed()
}

fn request() -> BoxedStrategy<Request> {
    prop_oneof![
        Just(()).prop_map(|()| Request::Describe {}),
        (
            any::<u64>(),
            any::<u64>(),
            ".{0,16}",
            proptest::collection::vec(wire(), 0..4)
        )
            .prop_map(|(request, target, method, arguments)| {
                Request::Start {
                    request,
                    target,
                    method,
                    arguments,
                }
            }),
        any::<u64>().prop_map(|request| Request::Poll { request }),
        (any::<u64>(), wire()).prop_map(|(request, value)| Request::Resume {
            request,
            result: Ok(value),
        }),
        (any::<u64>(), ".{0,16}").prop_map(|(request, error)| {
            Request::Resume {
                request,
                result: Err(error),
            }
        }),
        (any::<u64>(), any::<u64>())
            .prop_map(|(request, receipt)| Request::Undo { request, receipt }),
        any::<u64>().prop_map(|target| Request::Release { target }),
    ]
    .boxed()
}

// 首先直接比较原值与解码值；二次编码相等仅补充表示稳定性检查。
fn roundtrip<T: Serialize + ProtocolDecode + PartialEq + std::fmt::Debug>(
    value: &T,
) {
    let bytes = encode(value).unwrap();
    let decoded: T = decode(&bytes).unwrap();
    assert_eq!(&decoded, value);
    assert_eq!(encode(&decoded).unwrap(), bytes);
}

#[test]
fn semantic_equality_preserves_numeric_domains_and_zero_sign() {
    assert_ne!(Wire::Integer(0), Wire::Unsigned(0));
    assert_ne!(Wire::Unsigned(0), Wire::Float(0.0));
    assert_ne!(Wire::Float(0.0), Wire::Float(-0.0));
    roundtrip(&Wire::List(vec![
        Wire::Integer(i64::MIN),
        Wire::Integer(i64::MAX),
        Wire::Unsigned(u64::MAX),
        Wire::Float(0.0),
        Wire::Float(-0.0),
        Wire::Float(f64::MIN),
        Wire::Float(f64::MAX),
        Wire::Float(f64::from_bits(1)),
        Wire::Float(-f64::from_bits(1)),
    ]));
}

#[test]
fn control_responses_roundtrip() {
    // 无载荷控制帧与随机样本独立，每次回归覆盖一次即可。
    roundtrip(&Response::Pending {});
    roundtrip(&Response::Released {});
}

proptest! {
    #[test]
    fn recursive_wire_roundtrips(value in wire()) {
        roundtrip(&value);
    }

    #[test]
    fn protocol_objects_roundtrip(
        input in request(), value in wire(), receipt in proptest::option::of(any::<u64>()),
        error in ".{0,32}", target in any::<u64>(), contract in contract(),
    ) {
        roundtrip(&input);
        roundtrip(&Response::Description { contract });
        roundtrip(&Response::Complete { result: Ok(value.clone()), receipt });
        roundtrip(&Response::Complete { result: Err(error), receipt });
        roundtrip(&Response::HostCall {
            target, method: "callback".into(), arguments: vec![value],
        });
    }

    #[test]
    fn integers_binary_and_empty_values_are_lossless(
        signed in any::<i64>(), unsigned in any::<u64>(),
        bytes in proptest::collection::vec(any::<u8>(), 0..256),
    ) {
        roundtrip(&Wire::List(vec![
            Wire::Integer(signed), Wire::Unsigned(unsigned), Wire::Bytes(bytes),
            Wire::Null, Wire::String(String::new()), Wire::Bytes(vec![]),
            Wire::List(vec![]), Wire::Map(BTreeMap::new()),
        ]));
    }

    #[test]
    fn arbitrary_bytes_never_panic(
        bytes in proptest::collection::vec(any::<u8>(), 0..4096),
    ) {
        // 仅证明不 panic，不测量分配量；限长检查由独立头部回归覆盖。
        // 同时覆盖任意帧和合法前缀后的任意载荷。
        let _ = decode::<Wire>(&bytes);
        let _ = decode::<Request>(&bytes);
        let _ = decode::<Response>(&bytes);
        let mut frame = vec![0x92, 2];
        frame.extend(bytes);
        let _ = decode::<Wire>(&frame);
        let _ = decode::<Request>(&frame);
        let _ = decode::<Response>(&frame);
    }

    #[test]
    fn oversized_declared_lengths_fail_before_reading_payload(
        excess in 1u32..=1_000_000,
    ) {
        for (tag, limit, reason) in [
            (0xdb, MAX_STRING_BYTES, "string"),
            (0xc6, MAX_BINARY_BYTES, "binary"),
            (0xdd, MAX_CONTAINER_ITEMS, "container"),
            (0xdf, MAX_CONTAINER_ITEMS, "container"),
        ] {
            let mut frame = vec![0x92, 2, tag];
            frame.extend(((limit as u32) + excess).to_be_bytes());
            // 只有头部没有载荷：必须先报具体 Limit，不能报 Truncated/Schema。
            // 这验证检查顺序，不宣称测量了堆分配预算。
            prop_assert_eq!(scan::validate(&frame), Err(CodecError::Limit(reason)));
            prop_assert_eq!(decode::<Wire>(&frame).unwrap_err(), CodecError::Limit(reason));
            prop_assert_eq!(decode::<Request>(&frame).unwrap_err(), CodecError::Limit(reason));
            prop_assert_eq!(decode::<Response>(&frame).unwrap_err(), CodecError::Limit(reason));
        }
    }

    #[test]
    fn mutated_frames_are_rejected(
        value in wire(), input in request(), version in any::<u8>().prop_filter(
            "非当前版本", |version| *version != 2),
        suffix in proptest::collection::vec(any::<u8>(), 1..32), cut in any::<usize>(),
    ) {
        let mut frame = encode(&value).unwrap();
        let end = cut % frame.len();
        prop_assert!(decode::<Wire>(&frame[..end]).is_err());
        frame[1] = version;
        prop_assert!(decode::<Wire>(&frame).is_err());
        frame[1] = 2;
        frame.extend(suffix);
        prop_assert!(decode::<Wire>(&frame).is_err());
        // 默认序列化器把结构体编码成位置数组，必须在所有嵌套层拒绝。
        let mut positional = vec![0x92, 2];
        positional.extend(rmp_serde::to_vec(&input).unwrap());
        prop_assert!(decode::<Request>(&positional).is_err());
    }
}
