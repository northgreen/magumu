//! Independent hostile frames: no encoder is used to construct negative cases.
use super::*;
use crate::{
    Capability, Wire,
    wire::{Request, Response},
};
use composition_compat::{Contract, InterfaceId, Method, Shape};
use std::collections::BTreeMap;

fn hex_frame(hex: &str) -> Vec<u8> {
    hex.split_whitespace()
        .map(|byte| u8::from_str_radix(byte, 16).unwrap())
        .collect()
}

fn rejects<T: ProtocolDecode>(hex: &str) {
    let bytes = hex_frame(hex);
    assert!(
        matches!(decode::<T>(&bytes), Err(CodecError::Schema(_))),
        "accepted positional protocol object: {hex}"
    );
}

#[test]
fn positional_protocol_roots_are_rejected() {
    // Independently reproduced ordinal Bytes / Null and positional capability.
    rejects::<Wire>("92 02 92 06 c4 01 ff");
    rejects::<Wire>("92 02 92 00 c0");
    rejects::<Capability>("92 02 92 01 c0");
    // Named tags cannot make a positional object legal either.
    rejects::<Wire>("92 02 92 a5 42 79 74 65 73 c4 01 ff");
    rejects::<Wire>("92 02 92 a4 4e 75 6c 6c c0");
    rejects::<Request>("92 02 91 a8 44 65 73 63 72 69 62 65");
    rejects::<Response>("92 02 91 a7 50 65 6e 64 69 6e 67");
    rejects::<Contract>("92 02 93 93 a1 6e a1 69 01 80 80");
    rejects::<InterfaceId>("92 02 93 a1 6e a1 69 01");
    rejects::<Method>("92 02 92 90 81 a4 6b 69 6e 64 a4 4e 75 6c 6c");
    rejects::<Shape>("92 02 92 01 c0");
    rejects::<Shape>("92 02 92 a4 4e 75 6c 6c c0");
}

#[test]
fn buffered_wire_content_cannot_reintroduce_positional_objects() {
    // Host.value = [1,nil], including content-before-tag (Serde buffers it).
    rejects::<Wire>(
        "92 02 82 a4 6b 69 6e 64 a4 48 6f 73 74
        a5 76 61 6c 75 65 92 01 c0",
    );
    rejects::<Wire>(
        "92 02 82 a5 76 61 6c 75 65 92 01 c0
        a4 6b 69 6e 64 a4 48 6f 73 74",
    );
    rejects::<Wire>(
        "92 02 82 a4 6b 69 6e 64 a5 47 75 65 73 74
        a5 76 61 6c 75 65 92 01 c0",
    );
    // Record.value / Variant.value are anonymous protocol objects, not tuples.
    rejects::<Wire>(
        "92 02 82 a4 6b 69 6e 64 a6 52 65 63 6f 72 64
        a5 76 61 6c 75 65 92 a1 54 80",
    );
    rejects::<Wire>(
        "92 02 82 a4 6b 69 6e 64 a7 56 61 72 69 61 6e 74
        a5 76 61 6c 75 65 93 a1 54 a1 43 81 a4 6b 69 6e 64 a4 4e 75 6c 6c",
    );
    // Actual list/map containers stay legal, but each element must be an object.
    rejects::<Wire>(
        "92 02 82 a4 6b 69 6e 64 a4 4c 69 73 74
        a5 76 61 6c 75 65 91 92 00 c0",
    );
    rejects::<Wire>(
        "92 02 82 a4 6b 69 6e 64 a3 4d 61 70
        a5 76 61 6c 75 65 81 a1 78 92 00 c0",
    );
    // Request.arguments and Complete.result cannot hide a positional Wire.
    rejects::<Request>(
        "92 02 85 a9 6f 70 65 72 61 74 69 6f 6e a5 53 74 61 72 74
        a7 72 65 71 75 65 73 74 01 a6 74 61 72 67 65 74 00
        a6 6d 65 74 68 6f 64 a1 6d a9 61 72 67 75 6d 65 6e 74 73 91 92 00 c0",
    );
    rejects::<Response>(
        "92 02 83 a5 73 74 61 74 65 a8 43 6f 6d 70 6c 65 74 65
        a6 72 65 73 75 6c 74 81 a2 4f 6b 92 00 c0
        a7 72 65 63 65 69 70 74 c0",
    );
}

#[test]
fn nested_contract_objects_and_shape_payloads_require_maps() {
    // Capability.contract = positional Contract; required contract remains nil-able.
    rejects::<Capability>(
        "92 02 82 a2 69 64 01 a8 63 6f 6e 74 72 61 63 74
        93 93 a1 6e a1 69 01 80 80",
    );
    rejects::<Response>(
        "92 02 82 a5 73 74 61 74 65
        ab 44 65 73 63 72 69 70 74 69 6f 6e
        a8 63 6f 6e 74 72 61 63 74 93 93 a1 6e a1 69 01 80 80",
    );
    // Valid Contract map, positional InterfaceId.
    rejects::<Contract>(
        "92 02 83 a9 69 6e 74 65 72 66 61 63 65 93 a1 6e a1 69 01
        a5 74 79 70 65 73 80 a7 6d 65 74 68 6f 64 73 80",
    );
    // Valid Contract and InterfaceId maps, positional Method.
    rejects::<Contract>(
        "92 02 83 a9 69 6e 74 65 72 66 61 63 65
        83 a9 6e 61 6d 65 73 70 61 63 65 a1 6e a4 6e 61 6d 65 a1 69
        a5 6d 61 6a 6f 72 01 a5 74 79 70 65 73 80
        a7 6d 65 74 68 6f 64 73 81 a1 6d 92 90 81 a4 6b 69 6e 64 a4 4e 75 6c 6c",
    );
    rejects::<Shape>(
        "92 02 82 a4 6b 69 6e 64 a7 49 6e 74 65 67 65 72
        a5 76 61 6c 75 65 92 c3 40",
    );
    rejects::<Shape>(
        "92 02 82 a5 76 61 6c 75 65 91 40
        a4 6b 69 6e 64 a5 46 6c 6f 61 74",
    );
    rejects::<Shape>(
        "92 02 82 a4 6b 69 6e 64 a6 4f 62 6a 65 63 74
        a5 76 61 6c 75 65 93 a1 6e a1 69 01",
    );
    rejects::<Shape>(
        "92 02 82 a4 6b 69 6e 64 a4 4c 69 73 74
        a5 76 61 6c 75 65 92 01 c0",
    );
    rejects::<Shape>(
        "92 02 82 a4 6b 69 6e 64 a5 54 75 70 6c 65
        a5 76 61 6c 75 65 91 92 01 c0",
    );
    rejects::<Shape>(
        "92 02 82 a4 6b 69 6e 64 a6 52 65 63 6f 72 64
        a5 76 61 6c 75 65 81 a1 78 92 01 c0",
    );
}

#[test]
fn every_shape_ordinal_is_rejected_in_maps_and_positional_form() {
    // Cover all 15 current Shape variants, not only Null or Dynamic. The
    // scanner rejects integer identifiers before any Serde ordinal matching.
    for ordinal in 0..15 {
        for integer in [vec![ordinal], vec![0xcc, ordinal], vec![0xd0, ordinal]]
        {
            let mut map = b"\x92\x02\x81\xa4kind".to_vec();
            map.extend_from_slice(&integer);
            assert_eq!(
                decode::<Shape>(&map).unwrap_err(),
                CodecError::Invalid("enum tag must be a string")
            );
            let mut sequence = vec![0x92, 2, 0x92];
            sequence.extend(integer);
            sequence.push(0xc0);
            assert!(decode::<Shape>(&sequence).is_err());
        }
    }
    // Integer Shape tag nested inside a valid Shape List map.
    let nested = hex_frame(
        "92 02 82 a4 6b 69 6e 64 a4 4c 69 73 74
        a5 76 61 6c 75 65 81 a4 6b 69 6e 64 01",
    );
    assert_eq!(
        decode::<Shape>(&nested).unwrap_err(),
        CodecError::Invalid("enum tag must be a string")
    );
}

#[test]
fn independent_legal_array_frames_remain_accepted() {
    let list = hex_frame(
        "92 02 82 a4 6b 69 6e 64 a4 4c 69 73 74
        a5 76 61 6c 75 65 91 81 a4 6b 69 6e 64 a4 4e 75 6c 6c",
    );
    assert!(matches!(decode::<Wire>(&list).unwrap(), Wire::List(values)
        if matches!(values.as_slice(), [Wire::Null])));
    let tuple = hex_frame(
        "92 02 82 a4 6b 69 6e 64 a5 54 75 70 6c 65
        a5 76 61 6c 75 65 91 81 a4 6b 69 6e 64 a4 4e 75 6c 6c",
    );
    assert_eq!(
        decode::<Shape>(&tuple).unwrap(),
        Shape::Tuple(vec![Shape::Null])
    );
    let start = hex_frame(
        "92 02 85 a9 6f 70 65 72 61 74 69 6f 6e a5 53 74 61 72 74
        a7 72 65 71 75 65 73 74 01 a6 74 61 72 67 65 74 00
        a6 6d 65 74 68 6f 64 a1 6d a9 61 72 67 75 6d 65 6e 74 73
        91 81 a4 6b 69 6e 64 a4 4e 75 6c 6c",
    );
    assert!(
        matches!(decode::<Request>(&start).unwrap(), Request::Start { arguments, .. }
        if matches!(arguments.as_slice(), [Wire::Null]))
    );
}

#[test]
fn all_shape_variants_round_trip_through_nested_contracts() {
    let interface = InterfaceId {
        namespace: "test".into(),
        name: "strict".into(),
        major: 2,
    };
    let shapes = vec![
        Shape::Dynamic,
        Shape::Null,
        Shape::Bool,
        Shape::Integer {
            signed: true,
            bits: 64,
        },
        Shape::Float { bits: 64 },
        Shape::String,
        Shape::Bytes,
        Shape::List(Box::new(Shape::Null)),
        Shape::Map(Box::new(Shape::Null)),
        Shape::Tuple(vec![Shape::Null]),
        Shape::Record(BTreeMap::from([("kind".into(), Shape::Null)])),
        Shape::Variant(BTreeMap::from([("state".into(), Shape::Null)])),
        Shape::Ref("T".into()),
        Shape::Callable,
        Shape::Object(interface.clone()),
    ];
    for shape in &shapes {
        assert_eq!(decode::<Shape>(&encode(shape).unwrap()).unwrap(), *shape);
    }
    let contract = Contract {
        interface,
        types: BTreeMap::from([("T".into(), Shape::Null)]),
        methods: BTreeMap::from([(
            "m".into(),
            Method {
                arguments: shapes,
                output: Shape::Tuple(vec![]),
            },
        )]),
    };
    assert_eq!(
        decode::<Contract>(&encode(&contract).unwrap()).unwrap(),
        contract
    );
    let capability = Wire::Host(Capability {
        id: 7,
        contract: Some(contract),
    });
    let bytes = encode(&capability).unwrap();
    assert_eq!(
        format!("{:?}", decode::<Wire>(&bytes).unwrap()),
        format!("{capability:?}")
    );
}

#[test]
fn node_budget_rejects_headers_before_children_or_key_allocation() {
    // Root + child arrays + values use MAX_NODES-1 nodes. The final scalar
    // exactly fits; a map needs another value node and cannot fit its header.
    let mut bytes = vec![0x92, 2, 0x95];
    for count in [65_535_u16, 65_535, 65_535, 65_533] {
        bytes.push(0xdc);
        bytes.extend_from_slice(&count.to_be_bytes());
        bytes.extend(std::iter::repeat_n(0xc0, usize::from(count)));
    }
    bytes.push(0xc0);
    assert_eq!(scan::validate(&bytes), Ok(()));
    let mut budget = budget::Budget::default();
    assert_eq!(budget.accept(&bytes[2..]), Ok(()));

    // Reject a node-impossible map header before even demanding key bytes.
    let mut budget = budget::Budget::default();
    let mut prefix = bytes[..bytes.len() - 1].to_vec();
    assert!(scan::validate(&prefix).is_err());
    prefix.push(0x81);
    assert_eq!(scan::validate(&prefix), Err(CodecError::Limit("nodes")));
    assert_eq!(budget.accept(&prefix[2..]), Err(CodecError::Limit("nodes")));
}

#[test]
fn output_node_budget_stops_before_serializing_impossible_map_children() {
    use serde::ser::SerializeSeq;

    struct MapTripwire;
    impl Serialize for MapTripwire {
        fn serialize<S: serde::Serializer>(
            &self,
            serializer: S,
        ) -> std::result::Result<S::Ok, S::Error> {
            let _map = serializer.serialize_map(Some(1))?;
            panic!(
                "node-impossible map header must fail before visiting its keys"
            );
        }
    }
    struct NearlyFull;
    impl Serialize for NearlyFull {
        fn serialize<S: serde::Serializer>(
            &self,
            serializer: S,
        ) -> std::result::Result<S::Ok, S::Error> {
            let mut sequence = serializer.serialize_seq(Some(5))?;
            for count in [65_535, 65_535, 65_535, 65_533] {
                sequence.serialize_element(&vec![(); count])?;
            }
            sequence.serialize_element(&MapTripwire)?;
            sequence.end()
        }
    }
    assert_eq!(encode(&NearlyFull).unwrap_err(), CodecError::Limit("nodes"));
}
