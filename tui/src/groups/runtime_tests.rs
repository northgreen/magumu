//! 通过真实core协调器合同控制群提交的确认与取消。
use super::*;
use composition_compat::{ComponentValue, Effect, Object};
use magumu_session_api::{
    Command, ContentBlock, ImageRef, collaboration::Action,
};
use std::{cell::RefCell, rc::Rc};

pub(super) async fn exercise(group: Id, fail: bool, cancel: bool, edit: bool) {
    let app = composition_host::Application::new();
    app.start().await.unwrap();
    let mut snapshot = super::tests::ui(group).snapshot;
    snapshot.agents.insert(
        group,
        magumu_session_api::Agent {
            id: group,
            name: format!("Agent{group}"),
            role: "reviewer".into(),
            model: "demo".into(),
            workspace: ".".into(),
            session: group,
            current: None,
            queue: vec![],
            revision: 0,
            enabled: true,
            backend: None,
        },
    );
    // 默认窗口必须从完整快照装配，避免遗留空目录的Agent 0绑定。
    let mut initial = Ui::new(snapshot);
    let agent_tab = initial.desktop.active_tab().unwrap();
    initial.group_open(group).unwrap();
    initial.insert_text("冻结正文");
    let image = ImageRef {
        digest: format!("{group:064x}"),
        mime: "image/png".into(),
        width: 1,
        height: 1,
        bytes: 1,
        source: "属性测试导入".into(),
    };
    initial.pane().attachments.push(image.clone());
    let original = initial.desktop.focused().unwrap();
    let buffer = initial.desktop.window(original).unwrap().buffer;
    let snapshot = initial.snapshot.clone();
    let (entered, started) = tokio::sync::oneshot::channel();
    let entered = Rc::new(RefCell::new(Some(entered)));
    let (release, blocked) = tokio::sync::oneshot::channel();
    let blocked = Rc::new(RefCell::new(Some(blocked)));
    let service = app
        .provide(
            magumu_session_api::control::contract(),
            move |owner, executor| {
                let entered = entered.clone();
                let blocked = blocked.clone();
                let snapshot = snapshot.clone();
                Box::pin(async move {
                    Object::export(
                        &executor,
                        owner,
                        magumu_session_api::control::contract(),
                        move |_, method, mut args| {
                            let entered = entered.clone();
                            let blocked = blocked.clone();
                            let snapshot = snapshot.clone();
                            Box::pin(async move {
                                let value = match method.as_str() {
                                    "command" => {
                                        let command = Command::from_value(
                                            args.remove(0),
                                        )?;
                                        entered
                                            .borrow_mut()
                                            .take()
                                            .unwrap()
                                            .send(command)
                                            .unwrap();
                                        let receiver = blocked
                                            .borrow_mut()
                                            .take()
                                            .unwrap();
                                        let outcome: Result<Id> =
                                            receiver.await.unwrap();
                                        outcome.into_value()?
                                    }
                                    "snapshot" => Result::<
                                        magumu_session_api::Snapshot,
                                    >::Ok(
                                        snapshot
                                    )
                                    .into_value()?,
                                    _ => panic!("意外方法 {method}"),
                                };
                                Ok(Effect::read(value))
                            })
                        },
                    )
                })
            },
        )
        .await
        .unwrap();
    let scope = app
        .scope(
            "test.group.submit",
            vec![magumu_session_api::control::INTERFACE.into()],
        )
        .await
        .unwrap();
    let state = Rc::new(RefCell::new(initial));
    let changes = tokio::sync::watch::channel(0).0;
    crate::components::schedule_group_test(
        &app,
        &scope.context(),
        &state,
        &changes,
    )
    .unwrap();
    let command = started.await.unwrap();
    assert!(matches!(command, Command::Collaborate(Action::Post {
        group: target, text, blocks, ..
    }) if target == group && text == "冻结正文"
        && blocks == vec![ContentBlock::Image { image: image.clone() }]));
    assert!(
        crate::components::schedule_group_test(
            &app,
            &scope.context(),
            &state,
            &changes
        )
        .is_err()
    );
    if edit {
        state.borrow_mut().insert_text("等待时编辑");
    }
    let directory = state.borrow().action_directory.clone();
    let key = format!("group.submit:{:?}", Some(original));
    let task = directory.tasks.borrow_mut().remove(&key).unwrap();
    if cancel {
        task.abort();
    }
    state.borrow_mut().desktop.select_tab(agent_tab).unwrap();
    let default_window = state.borrow().default_view_window.unwrap();
    state.borrow_mut().focus_window(default_window).unwrap();
    state.borrow_mut().focus_editor().unwrap();
    assert_eq!(state.borrow().focused_agent(), Some(group));
    state.borrow_mut().insert_text("普通Agent独立草稿");
    if fail {
        let _ = release.send(Err(Error::InvalidTransition("受控失败".into())));
    } else {
        let _ = release.send(Ok(group));
    }
    let result = task.await;
    if cancel {
        assert!(result.unwrap_err().is_cancelled());
    } else {
        result.unwrap();
    }
    {
        let ui = state.borrow();
        assert_eq!(ui.pane_ref().unwrap().editor.text, "普通Agent独立草稿");
        let pane = ui
            .desktop
            .buffer(buffer)
            .unwrap()
            .content
            .pane
            .as_ref()
            .unwrap();
        if fail || cancel || edit {
            assert_eq!(pane.attachments, vec![image]);
            assert_eq!(
                pane.editor.text,
                if edit {
                    "冻结正文等待时编辑"
                } else {
                    "冻结正文"
                }
            );
        } else {
            assert!(pane.attachments.is_empty());
            assert!(pane.editor.text.is_empty());
        }
    }
    scope.close().await.unwrap();
    service.retire().await.unwrap();
    app.shutdown().await.unwrap();
}
