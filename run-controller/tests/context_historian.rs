use magumu_context::RecoveryStateExt;
use magumu_run_controller::*;
use std::{cell::RefCell, collections::VecDeque, rc::Rc};
use tokio_util::sync::CancellationToken;

fn plan() -> HistorianPlan {
    let mut session = Session {
        id: 1,
        messages: vec![
            Message::text("user", "约束"),
            Message::text("assistant", "已验证结果"),
        ],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 9,
        recovery: RecoveryState::default(),
    };
    synchronize(&mut session).unwrap();
    HistorianPlan {
        session,
        end: 2,
        generation: 0,
        layer_budgets: vec![1000, 500],
    }
}

fn builder() -> ContextBuilder {
    ContextBuilder {
        limit: 16000,
        output_reserve: 2000,
        margin: 100,
    }
}

#[tokio::test]
async fn multi_layer_generation_and_atomic_revision_lease_publication() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let plan = plan();
            let model = Rc::new(ScriptedModel(RefCell::new(VecDeque::from([
                Ok(vec![
                    ModelEvent::Text("P1：约束与证据".into()),
                    ModelEvent::Finished,
                ]),
                Ok(vec![
                    ModelEvent::Text("P2：核实结果".into()),
                    ModelEvent::Finished,
                ]),
            ]))));
            let layers = generate_compartments(
                plan.clone(),
                builder(),
                model,
                CancellationToken::new(),
            )
            .await
            .unwrap();
            assert_eq!(
                layers.iter().map(|layer| layer.level).collect::<Vec<_>>(),
                [1, 2]
            );
            assert_eq!(layers[0].sources, layers[1].sources);
            let mut state = plan.session.recovery.clone();
            let original = serde_json::to_string(&state).unwrap();
            assert_eq!(
                state.publish_layers(
                    &plan.session.messages,
                    10,
                    0,
                    layers.clone()
                ),
                Err(RecoveryError::InvalidSummary)
            );
            assert_eq!(serde_json::to_string(&state).unwrap(), original);
            assert_eq!(
                state.publish_layers(
                    &plan.session.messages,
                    9,
                    1,
                    layers.clone()
                ),
                Err(RecoveryError::InvalidLease)
            );
            state
                .publish_layers(&plan.session.messages, 9, 0, layers)
                .unwrap();
            assert_eq!(state.compartments.len(), 2);
            assert_eq!(state.operations.len(), 2);
            assert!(
                state
                    .operations
                    .iter()
                    .all(|operation| operation.status
                        == ProjectionStatus::Pending)
            );
            assert_eq!(state.historian_generation, 1);
        })
        .await;
}

#[tokio::test]
async fn truncated_or_cancelled_generation_cannot_advance_coverage() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let plan = plan();
            let original =
                serde_json::to_string(&plan.session.recovery).unwrap();
            let model =
                Rc::new(ScriptedModel(RefCell::new(VecDeque::from([Ok(
                    vec![
                        ModelEvent::Text("partial".into()),
                        ModelEvent::End(ModelFinish {
                            reason: StopReason::Length,
                            raw_reason: None,
                        }),
                    ],
                )]))));
            assert!(matches!(
                generate_compartments(
                    plan.clone(),
                    builder(),
                    model,
                    CancellationToken::new()
                )
                .await,
                Err(Error::ModelIncomplete { .. })
            ));
            assert_eq!(
                serde_json::to_string(&plan.session.recovery).unwrap(),
                original
            );
            let cancel = CancellationToken::new();
            cancel.cancel();
            let model = Rc::new(ScriptedModel(RefCell::new(VecDeque::new())));
            assert!(matches!(
                generate_compartments(plan, builder(), model, cancel).await,
                Err(Error::Cancelled)
            ));
        })
        .await;
}
