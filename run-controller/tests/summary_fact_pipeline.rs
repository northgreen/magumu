//! 随机关键事实经分层生成、最后层投影及Journal重开保持完整。
use magumu_context::RecoveryStateExt;
use magumu_run_controller::*;
use proptest::prelude::*;
use std::{cell::RefCell, rc::Rc};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

struct FactModel {
    facts: Vec<String>,
    seen: RefCell<Vec<ModelRequest>>,
}

impl Model for FactModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        for fact in &self.facts {
            assert!(request.messages.iter().any(|m| m.content.contains(fact)));
        }
        let layer = self.seen.borrow().len() + 1;
        self.seen.borrow_mut().push(request);
        let text = format!("LAYER_{layer}\n{}", self.facts.join("\n"));
        Box::pin(async move {
            events
                .send(ModelEvent::Text(text))
                .await
                .map_err(|_| Error::Cancelled)?;
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)?;
            Ok(())
        })
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn facts_constraints_and_todos_reach_last_layer_and_reopened_projection(
        suffix in "[a-zA-Z0-9]{12,40}",
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(check_pipeline(suffix)));
    }
}

async fn check_pipeline(suffix: String) {
    let facts = vec![
        format!("FACT_{suffix}"),
        format!("CONSTRAINT_{suffix}"),
        format!("TODO_{suffix}"),
    ];
    let mut session = Session {
        id: 1,
        messages: vec![
            Message::text("user", facts.join("\n")),
            Message::text("assistant", format!("已核验_{suffix}")),
        ],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 9,
        recovery: RecoveryState::default(),
    };
    synchronize(&mut session).unwrap();
    let original = serde_json::to_value(&session.messages).unwrap();
    let model = Rc::new(FactModel {
        facts: facts.clone(),
        seen: RefCell::new(vec![]),
    });
    let builder = ContextBuilder {
        limit: 16000,
        output_reserve: 2000,
        margin: 100,
    };
    let layers = generate_compartments(
        HistorianPlan {
            session: session.clone(),
            end: 2,
            generation: 0,
            layer_budgets: vec![1000, 500],
        },
        builder,
        model.clone(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(model.seen.borrow().len(), 2);
    assert_eq!(layers[0].sources, layers[1].sources);
    session
        .recovery
        .publish_layers(&session.messages, 9, 0, layers)
        .unwrap();
    assert_summary(&session, &facts, model.as_ref());

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("facts.jsonl");
    let (mut journal, _) = Journal::open(&path).unwrap();
    let mut snapshot = Snapshot::default();
    snapshot.sessions.insert(1, session);
    journal.append(&snapshot).unwrap();
    drop(journal);
    let (_, restored) = Journal::open(&path).unwrap();
    let session = &restored.sessions[&1];
    assert_eq!(serde_json::to_value(&session.messages).unwrap(), original);
    assert_eq!(session.recovery.compartments.len(), 2);
    assert_summary(session, &facts, model.as_ref());
    assert_eq!(model.seen.borrow().len(), 2, "投影与恢复保持只读计数");
}

fn assert_summary(session: &Session, facts: &[String], model: &dyn Model) {
    let builder = ContextBuilder {
        limit: 16000,
        output_reserve: 2000,
        margin: 100,
    };
    let (messages, _) =
        builder.build(session, "审查规则", "", &[], model).unwrap();
    let summary = messages
        .iter()
        .find(|message| message.content.contains("历史数据P2层"))
        .expect("主请求必须选择最后一层摘要");
    assert!(summary.content.contains("LAYER_2"));
    assert!(!summary.content.contains("LAYER_1"));
    for fact in facts {
        assert!(summary.content.contains(fact));
    }
}
