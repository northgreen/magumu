use super::*;
use magumu_collaboration::{
    Budget, CollaborationStateExt, Failure, GroupMessage, Principal, State,
    message_page_window,
};

fn interleaved_history() -> State {
    let mut state = State::default();
    for group in [1, 2] {
        state
            .create(
                group,
                format!("group {group}"),
                group + 2,
                vec![],
                Budget::default(),
                &Principal::User,
            )
            .unwrap();
    }
    state.messages = (100..530)
        .rev()
        .map(|id| GroupMessage {
            id,
            group: id % 2 + 1,
            author: Principal::User,
            text: format!("message {id}"),
            blocks: vec![],
            reply_to: None,
            root: id,
            hops: 0,
            deliveries: vec![],
            created_ms: 0,
        })
        .collect();
    state
}

#[tokio::test]
async fn managed_page_preserves_acceptance_order_and_exclusive_cursor() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            install(&application).await.unwrap();
            let state = interleaved_history();
            let group_ids: Vec<_> =
                (100..530).rev().filter(|id| id % 2 == 0).collect();
            for (after, offset) in
                [(None, 0), (Some(528), 1), (Some(100), group_ids.len())]
            {
                for limit in [1, 2, 20, 200] {
                    let window = message_page_window(
                        &state,
                        1,
                        &Principal::User,
                        after,
                        limit,
                    )
                    .unwrap();
                    assert!(
                        window.len() <= limit + usize::from(after.is_some())
                    );
                    let ids = window.iter().map(|message| message.id).collect();
                    let actual =
                        select(&application, ids, after, limit).await.unwrap();
                    let end = (offset + limit).min(group_ids.len());
                    assert_eq!(actual.as_slice(), &group_ids[offset..end]);
                }
            }
            application.shutdown().await.unwrap();
        })
        .await;
}

#[test]
fn host_rejects_cross_group_cursors_and_untrusted_output() {
    let state = interleaved_history();
    let outsider = Principal::Agent { agent: 4, run: 77 };
    assert!(matches!(
        message_page_window(&state, 1, &outsider, Some(529), 0),
        Err(Failure::PermissionDenied { group: 1 })
    ));
    assert!(matches!(
        message_page_window(&state, 1, &Principal::User, Some(529), 2),
        Err(Failure::UnknownMessage { message: 529 })
    ));
    let window =
        message_page_window(&state, 1, &Principal::User, None, 2).unwrap();
    assert!(check_selection(&[528, 526], &window).is_ok());
    for wrong in [vec![], vec![526, 528], vec![529, 526], vec![528, 528]] {
        assert!(matches!(
            check_selection(&wrong, &window),
            Err(Error::Protocol(_))
        ));
    }
}

#[tokio::test]
async fn retired_provider_rejects_new_page_selections() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            install(&application).await.unwrap();
            assert_eq!(
                select(&application, vec![1], None, 1).await.unwrap(),
                [1]
            );
            let provider =
                application.provider(INTERFACE).await.unwrap().unwrap();
            application.retire(provider.fiber).await.unwrap();
            assert!(matches!(
                select(&application, vec![1], None, 1).await,
                Err(Error::Protocol(_))
            ));
            application.shutdown().await.unwrap();
        })
        .await;
}
