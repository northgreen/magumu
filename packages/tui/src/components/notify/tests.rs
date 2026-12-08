use super::*;
use composition_compat::{ExportObject, Shape, Value};
use proptest::prelude::*;

#[test]
fn contract_has_only_typed_level_and_text() {
    let contract = Notify::contract();
    assert_eq!(contract.interface.key(), "ui.notify/v1");
    assert_eq!(contract.methods.len(), 1);
    let method = &contract.methods["notify"];
    assert_eq!(method.output, Shape::Null);
    assert_eq!(method.arguments.len(), 1);
    let Shape::Ref(request) = &method.arguments[0] else {
        panic!("通知请求必须保留名义DTO身份");
    };
    let Shape::Record(fields) = &contract.types[request] else {
        panic!("通知请求必须使用固定字段");
    };
    assert_eq!(fields.len(), 2);
    assert_eq!(fields["text"], Shape::String);
    let Shape::Ref(level) = &fields["level"] else {
        panic!("通知等级必须使用名义枚举");
    };
    let Shape::Variant(levels) = &contract.types[level] else {
        panic!("通知等级必须使用穷尽枚举");
    };
    assert_eq!(levels.len(), 4);
    for level in ["Debug", "Info", "Warning", "Error"] {
        assert_eq!(levels[level], Shape::Record(Default::default()));
    }
}

proptest! {
    #[test]
    fn generated_decoder_rejects_unknown_level_and_navigation(
        suffix in "[a-z]{1,30}", text in ".{0,160}",
    ) {
        let mut unknown = NotifyLevel::Debug.into_value().unwrap();
        let Value::Variant { case, .. } = &mut unknown else {
            panic!("通知等级必须编码为名义Variant");
        };
        *case = format!("unknown_{suffix}");
        prop_assert!(NotifyLevel::from_value(unknown).is_err());
        let mut value = NotificationRequest {
            level: NotifyLevel::Info, text,
        }.into_value().unwrap();
        let Value::Record { fields, .. } = &mut value else {
            panic!("通知请求必须编码为名义Record");
        };
        fields.insert("target".into(), Value::String(suffix));
        prop_assert!(NotificationRequest::from_value(value).is_err());
    }

    #[test]
    fn public_notification_uses_safe_history_and_refreshes(text in ".{0,160}") {
        let state = Rc::new(RefCell::new(Ui::new(Default::default())));
        state.borrow_mut().open_messages().unwrap();
        let (changes, receiver) = watch::channel(0);
        let notify = Notify::new(state.clone(), changes);
        let input = format!("{text}\u{1b}[31m{{value}}\u{7}");
        for (level, expected) in [
            (NotifyLevel::Debug, Level::Debug),
            (NotifyLevel::Info, Level::Info),
            (NotifyLevel::Warning, Level::Warning),
            (NotifyLevel::Error, Level::Error),
        ] {
            notify.notify(NotificationRequest {
                level, text: input.clone(),
            }).unwrap();
            let state = state.borrow();
            let record = state.notification_messages().back().unwrap();
            prop_assert_eq!(record.level, expected);
            prop_assert_eq!(&record.message, &crate::render::safe(&input));
            prop_assert!(record.target.is_none());
            let window = state.desktop.focused().unwrap();
            let buffer = state.desktop.window(window).unwrap().buffer;
            prop_assert!(state.desktop.buffer(buffer).unwrap().content.lines
                .iter().flat_map(|line| line.spans.iter())
                .any(|span| span.content.contains("{value}")),
                "消息列表必须保留正文中的花括号文本");
        }
        prop_assert_eq!(*receiver.borrow(), 4);
    }
}
