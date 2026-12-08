use super::*;
use proptest::prelude::*;

fn focused_buffer(ui: &Ui) -> crate::framework::BufferId {
    let window = ui.desktop.focused().unwrap();
    ui.desktop.window(window).unwrap().buffer
}
fn contents(ui: &Ui, buffer: crate::framework::BufferId) -> Vec<String> {
    ui.desktop
        .buffer(buffer)
        .unwrap()
        .content
        .lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect()
}

proptest! {
    #[test]
    fn command_and_action_share_ordered_complete_history(
        first in "[a-z]{1,80}", second in "[a-z]{1,80}",
    ) {
        let mut ui = Ui::new(Default::default());
        ui.notify(Level::Debug, format!("{first}\n{second}"));
        ui.notify(Level::Info, &second);
        let history = ui.notification_messages();
        let first_id = history[0].id;
        let second_id = history[1].id;
        prop_assert!(ui.command("/messages".into()).unwrap().is_none());
        let buffer = focused_buffer(&ui);
        prop_assert_eq!(&ui.desktop.buffer(buffer).unwrap().title, "MESSAGES");
        prop_assert_eq!(contents(&ui, buffer), vec![
            format!("#{first_id} Debug · {first}"), second.clone(),
            format!("#{second_id} Info · {second}"),
        ]);
        crate::actions::execute(&mut ui, "ui.messages", &serde_json::Value::Null)
            .unwrap();
        prop_assert_eq!(focused_buffer(&ui), buffer);
        prop_assert!(crate::commands::builtins().iter()
            .any(|command| command.name == "/messages"));
        prop_assert!(crate::actions::descriptors().iter()
            .any(|action| action.id == "ui.messages" && action.scope == "global"));
    }

    #[test]
    fn notification_refreshes_open_list_synchronously_without_refocusing(
        first in "[a-z]{1,80}", second in "[a-z]{1,80}",
        scroll in 0u16..20,
    ) {
        let mut ui = Ui::new(Default::default());
        ui.notify(Level::Debug, &first);
        ui.open_messages().unwrap();
        let window = ui.desktop.focused().unwrap();
        let buffer = focused_buffer(&ui);
        {
            let viewport = ui.desktop.viewport_mut(window).unwrap();
            viewport.follow = false;
            viewport.scroll = scroll;
        }
        let revision = ui.desktop.buffer(buffer).unwrap().revision;
        ui.notify(Level::Debug, &second);
        let record = ui.notification_messages().back().unwrap();
        let lines = contents(&ui, buffer);
        prop_assert_eq!(lines.last().unwrap(),
            &format!("#{} Debug · {second}", record.id));
        prop_assert!(ui.desktop.buffer(buffer).unwrap().revision > revision);
        prop_assert_eq!(ui.desktop.focused(), Some(window));
        let viewport = &ui.desktop.window(window).unwrap().viewport;
        prop_assert_eq!(viewport.scroll, scroll);
        prop_assert!(!viewport.follow);
    }

    #[test]
    fn closed_list_can_reopen_from_retained_history(text in "[a-z]{1,80}") {
        let mut ui = Ui::new(Default::default());
        ui.open_messages().unwrap();
        let window = ui.desktop.focused().unwrap();
        let previous = focused_buffer(&ui);
        ui.close_window(window).unwrap();
        ui.notify(Level::Debug, &text);
        ui.open_messages().unwrap();
        let current = focused_buffer(&ui);
        prop_assert_ne!(previous, current);
        prop_assert!(contents(&ui, current)[0].contains(&text));
    }
}
