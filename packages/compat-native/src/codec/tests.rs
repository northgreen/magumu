//! 固定黄金帧和整数边界，覆盖严格解码、能力方向与可选性能基线
use super::*;
use crate::{
    Capability, Wire,
    wire::{Request, Response},
};
use std::{collections::BTreeMap, hint::black_box, time::Instant};

#[path = "properties.rs"]
mod properties;

#[test]
fn independent_golden_frames_fix_envelope_tags_and_binary() {
    let describe = b"\x92\x02\x81\xa9operation\xa8Describe";
    assert_eq!(encode(&Request::Describe {}).unwrap(), describe);
    assert!(matches!(
        decode::<Request>(describe).unwrap(),
        Request::Describe {}
    ));
    let bytes = b"\x92\x02\x82\xa4kind\xa5Bytes\xa5value\xc4\x03\x00\x80\xff";
    assert_eq!(encode(&Wire::Bytes(vec![0, 128, 255])).unwrap(), bytes);
    assert!(
        matches!(decode::<Wire>(bytes).unwrap(), Wire::Bytes(value) if value == [0,128,255])
    );
    let pending = b"\x92\x02\x81\xa5state\xa7Pending";
    assert_eq!(encode(&Response::Pending {}).unwrap(), pending);
    let minimum = b"\x92\x02\x82\xa4kind\xa7Integer\xa5value\xd3\x80\x00\x00\x00\x00\x00\x00\x00";
    assert_eq!(encode(&Wire::Integer(i64::MIN)).unwrap(), minimum);
    let maximum = b"\x92\x02\x82\xa4kind\xa8Unsigned\xa5value\xcf\xff\xff\xff\xff\xff\xff\xff\xff";
    assert_eq!(encode(&Wire::Unsigned(u64::MAX)).unwrap(), maximum);
}

#[test]
fn typed_values_preserve_integer_extremes_and_capability_domains() {
    let values = Wire::List(vec![
        Wire::Integer(i64::MIN),
        Wire::Integer(i64::MAX),
        Wire::Unsigned(u64::MAX),
        Wire::Null,
        Wire::Bool(true),
        Wire::Float(0.125),
        Wire::String("中文".into()),
        Wire::List(vec![]),
        Wire::Map(BTreeMap::new()),
        Wire::Map(BTreeMap::from([
            ("kind".into(), Wire::Unsigned(4)),
            ("operation".into(), Wire::Integer(-1)),
            ("state".into(), Wire::List(vec![])),
        ])),
        Wire::Record {
            type_name: "DTO/v2".into(),
            fields: BTreeMap::new(),
        },
        Wire::Variant {
            type_name: "Error/v2".into(),
            case: "Cancelled".into(),
            value: Box::new(Wire::Null),
        },
        Wire::Host(Capability {
            id: u64::MAX,
            contract: None,
        }),
        Wire::Guest(Capability {
            id: u64::MAX,
            contract: None,
        }),
    ]);
    let encoded = encode(&values).unwrap();
    let decoded: Wire = decode(&encoded).unwrap();
    assert_eq!(format!("{decoded:?}"), format!("{values:?}"));
}

#[test]
fn malformed_frames_are_rejected_before_deserialization() {
    let cases: &[&[u8]] = &[
        b"",
        b"\x92",
        b"\x92\x01\xc0",
        b"{\"operation\":\"Describe\"}",
        b"\x92\x02\xc0\xc0",
        b"\x92\x02\xa1\xff",
        b"\x92\x02\xdb\xff\xff\xff\xff",
        b"\x92\x02\xc6\xff\xff\xff\xff",
        b"\x92\x02\xdd\xff\xff\xff\xff",
        b"\x92\x02\xc1",
        b"\x92\x02\xd4\x00\x01",
        b"\x92\x02\x81\x01\xc0",
        b"\x92\x02\x82\xa1a\x00\xa1a\x01",
        b"\x92\x02\xcb\x7f\xf0\x00\x00\x00\x00\x00\x00",
        b"\x92\x02\xca\x7f\xc0\x00\x00",
    ];
    for bytes in cases {
        assert!(decode::<Wire>(bytes).is_err(), "accepted {bytes:?}");
    }
    let golden = encode(&Request::Describe {}).unwrap();
    for end in 0..golden.len() {
        assert!(decode::<Request>(&golden[..end]).is_err());
    }
    let unknown = b"\x92\x02\x81\xa9operation\xa3Bad";
    assert!(decode::<Request>(unknown).is_err());
    let unknown_field = b"\x92\x02\x82\xa9operation\xa8Describe\xa1x\xc0";
    assert!(decode::<Request>(unknown_field).is_err());
    let fake_binary = b"\x92\x02\x82\xa4kind\xa5Bytes\xa5value\x91\x00";
    assert!(decode::<Wire>(fake_binary).is_err());
    let fake_string = b"\x92\x02\x82\xa4kind\xa5Bytes\xa5value\xa1a";
    assert!(decode::<Wire>(fake_string).is_err());
    let numeric_tag = b"\x92\x02\x81\xa4kind\x00";
    assert!(decode::<Wire>(numeric_tag).is_err());
    let numeric_request = b"\x92\x02\x81\xa9operation\x00";
    assert!(decode::<Request>(numeric_request).is_err());
    let no_receipt = b"\x92\x02\x82\xa5state\xa8Complete\xa6result\x81\xa2Ok\x81\xa4kind\xa4Null";
    assert!(decode::<Response>(no_receipt).is_err());
    let no_contract = b"\x92\x02\x82\xa4kind\xa4Host\xa5value\x81\xa2id\x01";
    assert!(decode::<Wire>(no_contract).is_err());
}

#[test]
fn resource_limits_apply_in_both_directions() {
    let mut deep = vec![0x92, 2];
    deep.extend(std::iter::repeat_n(0x91, MAX_DEPTH + 1));
    deep.push(0xc0);
    assert_eq!(scan::validate(&deep), Err(CodecError::Limit("depth")));
    assert!(encode(&Wire::String("a".repeat(MAX_STRING_BYTES + 1))).is_err());
    assert!(encode(&Wire::Bytes(vec![0; MAX_BINARY_BYTES + 1])).is_err());
    assert!(
        encode(&Wire::List(vec![Wire::Null; MAX_CONTAINER_ITEMS + 1])).is_err()
    );
    assert!(encode(&Wire::Float(f64::NAN)).is_err());
    let mut nested = Wire::Null;
    for _ in 0..128 {
        nested = Wire::List(vec![nested]);
    }
    assert_eq!(encode(&nested).unwrap_err(), CodecError::Limit("depth"));
    assert_eq!(
        scan::validate(&vec![0; MAX_FRAME_BYTES + 1]),
        Err(CodecError::Limit("frame"))
    );
}

#[test]
fn output_budget_checks_headers_before_serializing_children() {
    struct LargeSequence;
    impl Serialize for LargeSequence {
        fn serialize<S: serde::Serializer>(
            &self,
            serializer: S,
        ) -> std::result::Result<S::Ok, S::Error> {
            let _sequence =
                serializer.serialize_seq(Some(MAX_CONTAINER_ITEMS + 1))?;
            panic!("oversized header must fail before serializing any child");
        }
    }
    assert_eq!(
        encode(&LargeSequence).unwrap_err(),
        CodecError::Limit("container")
    );
    let encoded = encode(&callback_payload()).unwrap();
    let mut budget = budget::Budget::default();
    for byte in &encoded[2..] {
        budget.accept(std::slice::from_ref(byte)).unwrap();
    }
}

#[test]
fn deterministic_malformed_corpus_never_panics() {
    let mut state = 0x12345678u32;
    for size in 0..512 {
        let mut bytes = vec![0x92, 2];
        for _ in 0..size {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            bytes.push(state as u8);
        }
        let _ = decode::<Response>(&bytes);
    }
}

fn callback_payload() -> Request {
    Request::Start {
        request: 31,
        target: 7,
        method: "callback".into(),
        arguments: vec![
            Wire::Host(Capability {
                id: 9,
                contract: None,
            }),
            Wire::Record {
                type_name: "ToolResult/v2".into(),
                fields: BTreeMap::from([
                    (
                        "stdout".into(),
                        Wire::String(
                            "src/main.rs:31: finished processing input\n"
                                .repeat(100),
                        ),
                    ),
                    (
                        "bytes".into(),
                        Wire::Bytes((0..=255).cycle().take(4096).collect()),
                    ),
                    ("sequence".into(), Wire::Unsigned(u64::MAX)),
                ]),
            },
        ],
    }
}

/// Explicit opt-in, small repeatable CPU/payload comparison; no allocation claim.
#[test]
#[ignore = "run with --ignored --nocapture to measure JSON versus ABI v2"]
fn json_messagepack_callback_baseline() {
    let request = callback_payload();
    let iterations = 2000;
    let json = serde_json::to_vec(&request).unwrap();
    let binary = encode(&request).unwrap();
    let start = Instant::now();
    for _ in 0..iterations {
        black_box(serde_json::to_vec(black_box(&request)).unwrap());
    }
    let json_encode = start.elapsed();
    let start = Instant::now();
    for _ in 0..iterations {
        black_box(encode(black_box(&request)).unwrap());
    }
    let binary_encode = start.elapsed();
    let start = Instant::now();
    for _ in 0..iterations {
        black_box(serde_json::from_slice::<Request>(black_box(&json)).unwrap());
    }
    let json_decode = start.elapsed();
    let start = Instant::now();
    for _ in 0..iterations {
        black_box(decode::<Request>(black_box(&binary)).unwrap());
    }
    let binary_decode = start.elapsed();
    println!(
        concat!(
            "iterations={} JSON bytes={} encode={:?} decode={:?}; ",
            "MessagePack bytes={} encode={:?} decode={:?}"
        ),
        iterations,
        json.len(),
        json_encode,
        json_decode,
        binary.len(),
        binary_encode,
        binary_decode
    );
    assert!(binary.len() < json.len());
}
