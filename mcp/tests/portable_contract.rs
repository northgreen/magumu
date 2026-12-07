//! 同源组件与纯 DTO 客户端共享完整合同，字段和可选计数逐项保持。
use composition_compat::{ComponentValue, Data, ExportObject};
use magumu_mcp::external::{Mcp, McpInputs};
use magumu_mcp_protocol::service::{Inputs, Management, Request, Response};
use std::collections::BTreeMap;

#[test]
fn portable_implementation_and_dto_client_have_identical_contracts_and_inputs()
{
    assert_eq!(Mcp::contract(), Management::contract());
    let mut implementation = BTreeMap::new();
    let mut protocol = BTreeMap::new();
    assert_eq!(
        McpInputs::shape(&mut implementation),
        Inputs::shape(&mut protocol)
    );
    assert_eq!(implementation, protocol);
    let input = Inputs {
        settings: Data::from_json(serde_json::json!({"servers": {}})).unwrap(),
        oauth_root: "/private/owned-by-host".into(),
    };
    let encoded = input.into_value().unwrap();
    let decoded = McpInputs::from_value(encoded.clone()).unwrap();
    let round_trip = Inputs::from_value(decoded.into_value().unwrap()).unwrap();
    assert_eq!(round_trip.oauth_root, "/private/owned-by-host");
    assert_eq!(
        round_trip.settings.into_json().unwrap(),
        serde_json::json!({"servers": {}})
    );
}
#[test]
fn prompt_request_and_material_response_keep_known_owned_fields() {
    let input = Request::Prompt(
        "服务器".into(),
        "review".into(),
        BTreeMap::from([("subject".into(), "原始正文".into())]),
    );
    let Request::Prompt(server, name, arguments) =
        Request::from_value(input.into_value().unwrap()).unwrap()
    else {
        panic!()
    };
    assert_eq!((server.as_str(), name.as_str()), ("服务器", "review"));
    assert_eq!(arguments["subject"], "原始正文");
    let response = Response::Resource(vec![
        magumu_mcp_protocol::material::ResourceContent {
            uri: "mcp://fixture/external".into(),
            mime: None,
            text: "作为数据保留".into(),
        },
    ]);
    let Response::Resource(contents) =
        Response::from_value(response.into_value().unwrap()).unwrap()
    else {
        panic!()
    };
    assert_eq!(contents[0].mime, None);
    assert_eq!(contents[0].text, "作为数据保留");
}
#[test]
fn unknown_sdk_byte_counters_remain_none_and_real_zero_remains_zero() {
    let progress = magumu_run_controller::network_audit::Progress {
        sent_bytes: None,
        received_bytes: Some(0),
        ..Default::default()
    };
    let decoded = magumu_run_controller::network_audit::Progress::from_value(
        progress.into_value().unwrap(),
    )
    .unwrap();
    assert_eq!(decoded.sent_bytes, None);
    assert_eq!(decoded.received_bytes, Some(0));
}
