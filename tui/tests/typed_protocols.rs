//! 协议直接检查Value中的名义身份、字段与错误，不借助JSON往返
use composition_compat::{ComponentValue, Data, Shape, Value};
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MediaKeyCode,
    MouseButton, MouseEvent, MouseEventKind,
};
use magumu_tui::components::{
    Document, InputAction,
    action_registry::{Descriptor, Invocation},
    content::ReadReply,
};
use std::collections::BTreeMap;

fn fields(value: &mut Value) -> &mut composition_compat::ValueMap {
    let Value::Record { fields, .. } = value else {
        panic!("expected record")
    };
    fields
}
fn payload(value: &mut Value) -> &mut composition_compat::ValueMap {
    let Value::Variant { value, .. } = value else {
        panic!("expected variant")
    };
    let Value::Map(fields) = value.as_mut() else {
        panic!("expected variant fields")
    };
    fields
}
#[test]
fn document_has_stable_identity_and_rejects_unknown_or_missing_fields() {
    let mut value = Document::text("中文🦀").into_value().unwrap();
    let Value::Record { type_name, .. } = &value else {
        panic!("document must be record")
    };
    assert_eq!(type_name, "ui.document/v2");
    let document = Document::from_value(value.clone()).unwrap();
    assert_eq!(document.lines[0].spans[0].text, "中文🦀");
    fields(&mut value).insert("unexpected".into(), Value::Bool(true));
    assert!(Document::from_value(value.clone()).is_err());
    fields(&mut value).remove("unexpected");
    fields(&mut value).remove("blocks");
    assert!(Document::from_value(value).is_err());
}
#[test]
fn key_protocol_preserves_extended_codes_kinds_locks_and_modifiers() {
    for code in [
        KeyCode::Char('🦀'),
        KeyCode::F(24),
        KeyCode::Media(MediaKeyCode::PlayPause),
        KeyCode::CapsLock,
    ] {
        let event = KeyEvent::new_with_kind_and_state(
            code,
            KeyModifiers::CONTROL | KeyModifiers::SUPER | KeyModifiers::META,
            KeyEventKind::Repeat,
            KeyEventState::KEYPAD | KeyEventState::CAPS_LOCK,
        );
        let value = InputAction::Key(event).into_value().unwrap();
        let InputAction::Key(decoded) = InputAction::from_value(value).unwrap()
        else {
            panic!("key action")
        };
        assert_eq!(decoded.code, event.code);
        assert_eq!(decoded.kind, event.kind);
        assert_eq!(decoded.modifiers, event.modifiers);
        assert_eq!(decoded.state, event.state);
    }
}
#[test]
fn key_protocol_rejects_non_unicode_scalar_before_native_dispatch() {
    let mut value = InputAction::Key(KeyCode::Char('a').into())
        .into_value()
        .unwrap();
    let key = payload(&mut value).get_mut("_0").unwrap();
    let code = fields(key).get_mut("code").unwrap();
    payload(code).insert("_0".into(), Value::Unsigned(0xd800));
    assert!(InputAction::from_value(value).is_err());
}

#[test]
fn native_unknown_flags_are_not_silently_dropped() {
    let event =
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::from_bits_retain(0x80));
    assert!(InputAction::Key(event).into_value().is_err());
    let event = KeyEvent::new_with_kind_and_state(
        KeyCode::Char('a'),
        KeyModifiers::NONE,
        KeyEventKind::Press,
        KeyEventState::from_bits_retain(0x80),
    );
    assert!(InputAction::Key(event).into_value().is_err());
}
#[test]
fn mouse_protocol_preserves_button_coordinates_and_modifiers() {
    let event = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Right),
        column: u16::MAX,
        row: 17,
        modifiers: KeyModifiers::ALT,
    };
    let value = InputAction::Mouse(event).into_value().unwrap();
    let InputAction::Mouse(decoded) = InputAction::from_value(value).unwrap()
    else {
        panic!("mouse action")
    };
    assert_eq!(decoded, event);
}
#[test]
fn dynamic_arguments_are_data_and_cannot_smuggle_nominal_values() {
    let arguments =
        serde_json::json!({"kind":"Object","id":u64::MAX,"items":[null,true]});
    let invocation = Invocation {
        node: None,
        action: "example.inspect".into(),
        version: 7,
        arguments: arguments.clone(),
        window: Some(11),
        buffer: Some(12),
        agent: None,
    };
    let mut value = invocation.into_value().unwrap();
    assert_eq!(
        Invocation::from_value(value.clone()).unwrap().arguments,
        arguments
    );
    fields(&mut value).insert(
        "arguments".into(),
        Document::text("not data").into_value().unwrap(),
    );
    assert!(Invocation::from_value(value.clone()).is_err());
    fields(&mut value).insert(
        "arguments".into(),
        Data::Bytes(vec![0, 255]).into_value().unwrap(),
    );
    assert!(
        Invocation::from_value(value).is_err(),
        "JSON参数子集不能隐式把Bytes转数组"
    );
}
#[test]
fn schema_is_a_structured_recursive_protocol_and_keeps_exact_shapes() {
    let descriptor = Descriptor {
        id: "example.inspect".into(),
        name: "检查".into(),
        scope: "global".into(),
        description: "精确Schema".into(),
        version: 3,
        parameters: Shape::Record(BTreeMap::from([(
            "values".into(),
            Shape::List(Box::new(Shape::Integer {
                signed: false,
                bits: 64,
            })),
        )])),
        types: BTreeMap::new(),
    };
    let expected = descriptor.parameters.clone();
    let mut value = descriptor.into_value().unwrap();
    let decoded = Descriptor::from_value(value.clone()).unwrap();
    assert_eq!(decoded.parameters, expected);
    decoded.argument_contract().validate().unwrap();
    fields(&mut value).insert(
        "parameters".into(),
        Value::String("{\"kind\":\"Dynamic\"}".into()),
    );
    assert!(
        Descriptor::from_value(value).is_err(),
        "Schema字符串不能充当结构化协议"
    );
}
#[test]
fn paged_content_keeps_its_output_budget_without_text_encoding() {
    let reply = ReadReply::Messages(vec![magumu_orchestration::Message::text(
        "assistant",
        "x".repeat(8_388_609),
    )]);
    assert!(reply.into_value().is_err());
    let reply = ReadReply::Messages(vec![magumu_orchestration::Message::text(
        "assistant",
        "small",
    )]);
    let value = reply.into_value().unwrap();
    assert!(ReadReply::from_value(value).is_ok());
}
