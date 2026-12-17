//! 生产 Journal 经真实 core 分页读取、冻结及回收。
use crate::{Application, Journal, Message, RecoveryState, Session, Snapshot};
use magumu_session_api::components::history::{Client, INTERFACE, contract};
use magumu_session_api::history::*;
use magumu_session_api::history_access::{HistoryReadCheck, HistoryReadGrant};
use magumu_session_api::{SourceEntry, components::history_access};
use std::{cell::Cell, rc::Rc};

mod legacy;

fn source_scope() -> HistoryScope {
    HistoryScope {
        project: "isolated-history-service".into(),
        session: 7,
    }
}

fn snapshot(text: &str) -> Snapshot {
    let mut session = Session {
        id: 7,
        messages: vec![Message::text("user", text)],
        summaries: vec![],
        context_tokens: 0,
        context_revision: 1,
        recovery: RecoveryState::default(),
    };
    session.recovery.project.id = source_scope().project;
    magumu_context::synchronize(&mut session).unwrap();
    let mut snapshot = Snapshot::default();
    snapshot.sessions.insert(7, session);
    snapshot
}

async fn read_content(
    client: &Client,
    view: &FrozenView,
    message: u64,
) -> Vec<u8> {
    let mut cursor = None;
    let mut content = Vec::new();
    let mut pages = 0;
    loop {
        let page = client
            .read(
                view.clone(),
                message,
                BodyField::Content,
                cursor,
                PageBudget {
                    items: 1,
                    bytes: 64 * 1024,
                },
            )
            .await
            .unwrap()
            .unwrap();
        assert!(page.bytes.len() <= 64 * 1024);
        assert!(std::str::from_utf8(&page.bytes).is_ok());
        content.extend(page.bytes);
        pages += 1;
        cursor = page.next;
        if cursor.is_none() {
            assert!(pages > 1);
            return content;
        }
    }
}

async fn directory_page(
    client: &Client,
    view: &FrozenView,
    cursor: Option<MetadataCursor>,
) -> MetadataPage {
    client
        .directory(
            view.clone(),
            cursor,
            PageBudget {
                items: 1,
                bytes: 4096,
            },
        )
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn managed_history_pages_survive_reopen_and_release_owner() {
    tokio::task::LocalSet::new().run_until(scenario()).await;
}

async fn scenario() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("source.jsonl");
    let (mut journal, _) = Journal::open(&path).unwrap();
    let text = "连续运行的原文🦀".repeat(16384);
    let mut snapshot = snapshot(&text);
    let source = snapshot.sessions[&7].recovery.sources[0].reference.clone();
    assert_eq!(
        source.digest,
        magumu_context::digest(&snapshot.sessions[&7].messages)
    );
    journal.append(&snapshot).unwrap();
    let application = Application::new();
    application.start().await.unwrap();
    let writer = super::super::journal::install(&application, journal)
        .await
        .unwrap();
    let client = Client::new(application.clone());
    let view = client.latest(source_scope()).await.unwrap().unwrap();
    let first = directory_page(&client, &view, None).await;
    assert_eq!(first.items.len(), 1);
    assert_eq!(first.items[0].source, source);
    assert!(first.next.is_none());
    assert_eq!(
        client.version(view.clone(), source.message).await.unwrap(),
        Ok(1)
    );
    assert_eq!(
        client
            .message_size(view.clone(), source.message)
            .await
            .unwrap(),
        Ok(serde_json::to_vec(&snapshot.sessions[&7].messages[0])
            .unwrap()
            .len() as u64)
    );
    assert_eq!(
        read_content(&client, &view, source.message).await,
        text.as_bytes()
    );

    let tail = client
        .read_content_before(
            view.clone(),
            source.message,
            None,
            PageBudget {
                items: 1,
                bytes: 64 * 1024,
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert!(tail.start_chunk > 0);
    assert_eq!(tail.bytes, text.as_bytes()[tail.start_byte as usize..]);
    assert!(tail.next.is_none());

    snapshot.sequence += 1;
    let session = snapshot.sessions.get_mut(&7).unwrap();
    session
        .messages
        .push(Message::text("assistant", "下一条原文"));
    magumu_context::synchronize(session).unwrap();
    let next_source = session.recovery.sources[1].reference.clone();
    writer.append(&snapshot).await.unwrap();
    let latest = client.latest(source_scope()).await.unwrap().unwrap();
    assert!(latest.durable_waterline > view.durable_waterline);
    let tail = client
        .window(
            latest.clone(),
            None,
            true,
            PageBudget {
                items: 1,
                bytes: 4096,
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tail.items.len(), 1);
    assert_eq!(tail.items[0].source, next_source);
    assert_eq!(tail.continuation, Some(1));
    let previous = client
        .window(
            latest.clone(),
            tail.continuation,
            true,
            PageBudget {
                items: 1,
                bytes: 4096,
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(previous.items[0].source, source);
    assert!(previous.continuation.is_none());
    let first = directory_page(&client, &latest, None).await;
    let second = directory_page(&client, &latest, first.next).await;
    assert_eq!(second.items[0].source, next_source);
    assert!(second.next.is_none());
    let frozen = directory_page(&client, &view, None).await;
    assert_eq!(frozen.items.len(), 1);
    assert!(frozen.next.is_none());
    assert_eq!(
        client
            .version(view.clone(), next_source.message)
            .await
            .unwrap(),
        Err(HistoryError::MissingSource)
    );
    assert_eq!(
        read_content(&client, &view, source.message).await,
        text.as_bytes()
    );

    // 读写接口属于同一组件；发现历史接口不会新增存储 owner。
    let storage_owner = application
        .provider(super::super::journal::STORAGE)
        .await
        .unwrap();
    assert_eq!(
        application.provider(INTERFACE).await.unwrap(),
        storage_owner
    );
    application.shutdown().await.unwrap();
    // 根排空后控制通道已退役；关闭回执与端点计数共同确认释放。
    assert_eq!(
        format!("{:?}", application.status().await.unwrap_err()),
        "Core(RuntimeClosed)"
    );
    assert_eq!(application.executor().live_endpoints(), 0);
    assert!(matches!(
        client.latest(source_scope()).await,
        Err(crate::Error::Protocol(_))
    ));

    // 保留旧 Client/JournalClient 仍能释放来源锁并重开真实持久库。
    let (reopened, restored) = Journal::open(&path).unwrap();
    assert_eq!(restored.sessions[&7].messages.len(), 2);
    let page = reopened
        .history()
        .unwrap()
        .directory(
            &view,
            None,
            PageBudget {
                items: 1,
                bytes: 4096,
            },
        )
        .unwrap();
    assert_eq!(page.items[0].source, source);
    assert_eq!(
        client_contract_methods(),
        [
            "directory",
            "latest",
            "message_size",
            "read",
            "read_content_before",
            "read_messages",
            "version",
            "window"
        ]
    );
}

fn client_contract_methods() -> Vec<String> {
    contract().methods.keys().cloned().collect()
}

#[derive(composition_host::Component)]
struct AccessFixture {
    #[input]
    checks: Rc<Cell<usize>>,
    #[input]
    sources: Vec<SourceEntry>,
    #[input]
    revoke_at: usize,
}

#[composition_compat::component_interface(
    namespace = "agent",
    name = "history_access",
    version = 2
)]
impl AccessFixture {
    pub fn check_range(
        &self,
        grant: HistoryReadGrant,
        start: usize,
        count: usize,
    ) -> composition_compat::Result<crate::Result<Vec<SourceEntry>>> {
        assert_eq!(grant.agent, 1);
        let checks = self.checks.get() + 1;
        self.checks.set(checks);
        assert_eq!(checks % 2, 1);
        Ok(Ok(self.sources[start..start + count].to_vec()))
    }

    pub fn check(
        &self,
        request: HistoryReadCheck,
    ) -> composition_compat::Result<crate::Result<HistoryReadGrant>> {
        let grant = request.expected.unwrap();
        assert_eq!(request.agent, grant.agent);
        assert!(self.sources.starts_with(&request.sources));
        assert!(!request.sources.is_empty());
        let check = self.checks.get() + 1;
        self.checks.set(check);
        if check >= self.revoke_at {
            return Ok(Err(crate::Error::PermissionDenied("revoked".into())));
        }
        Ok(Ok(grant))
    }
}

#[tokio::test]
async fn authorized_size_rechecks_live_access_before_delivery() {
    tokio::task::LocalSet::new()
        .run_until(authorized_size_scenario())
        .await;
}

async fn authorized_size_scenario() {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        Journal::open(&directory.path().join("auth")).unwrap();
    let snapshot = snapshot(&"🦀\n\"".repeat(64 * 1024));
    let session = &snapshot.sessions[&7];
    let source: SourceEntry = session.recovery.sources[0].clone();
    let size = serde_json::to_vec(&session.messages[0]).unwrap().len() as u64;
    journal.append(&snapshot).unwrap();
    let application = Application::new();
    application.start().await.unwrap();
    let _writer = super::super::journal::install(&application, journal)
        .await
        .unwrap();
    let checks = Rc::new(Cell::new(0));
    application
        .install::<AccessFixture>(AccessFixtureInputs {
            checks: checks.clone(),
            sources: vec![source.clone()],
            revoke_at: 4,
        })
        .await
        .unwrap();
    let storage = Client::new(application.clone());
    let client = history_access::Client::new(application.clone());
    let history = storage.latest(source_scope()).await.unwrap().unwrap();
    let view = history_access::ReadView {
        grant: HistoryReadGrant {
            project: history.scope.project.clone(),
            session: history.scope.session,
            agent: 1,
            context_revision: 0,
            policy_revision: 0,
        },
        history,
    };
    assert_eq!(
        client.message_size(&view, source.clone()).await.unwrap(),
        Ok(size)
    );
    assert_eq!(checks.get(), 2);
    for expected_checks in [4, 5] {
        assert!(matches!(
            client.message_size(&view, source.clone()).await,
            Err(crate::Error::PermissionDenied(_))
        ));
        assert_eq!(checks.get(), expected_checks);
    }
    application.shutdown().await.unwrap();
}

#[tokio::test]
async fn memory_journal_reports_not_durable_and_closes_read_service() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            let _writer =
                super::super::journal::install(&application, Journal::memory())
                    .await
                    .unwrap();
            let client = Client::new(application.clone());
            assert_eq!(
                client.latest(source_scope()).await.unwrap(),
                Err(HistoryError::NotDurable)
            );
            application.shutdown().await.unwrap();
            assert_eq!(
                format!("{:?}", application.status().await.unwrap_err()),
                "Core(RuntimeClosed)"
            );
            assert_eq!(application.executor().live_endpoints(), 0);
            assert!(matches!(
                client.latest(source_scope()).await,
                Err(crate::Error::Protocol(_))
            ));
        })
        .await;
}

#[tokio::test]
async fn authorized_bulk_read_rechecks_exact_sources_before_delivery() {
    tokio::task::LocalSet::new()
        .run_until(authorized_bulk_read_scenario())
        .await;
}

async fn authorized_bulk_read_scenario() {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        Journal::open(&directory.path().join("bulk")).unwrap();
    let mut snapshot = snapshot(&"原始正文🦀".repeat(20_000));
    let session = snapshot.sessions.get_mut(&7).unwrap();
    session.messages.push(Message::text("assistant", "second"));
    magumu_context::synchronize(session).unwrap();
    let sources = session.recovery.sources.clone();
    journal.append(&snapshot).unwrap();
    let application = Application::new();
    application.start().await.unwrap();
    let _writer = super::super::journal::install(&application, journal)
        .await
        .unwrap();
    let checks = Rc::new(Cell::new(0));
    application
        .install::<AccessFixture>(AccessFixtureInputs {
            checks: checks.clone(),
            sources: sources.clone(),
            revoke_at: 4,
        })
        .await
        .unwrap();
    let storage = Client::new(application.clone());
    let client = history_access::Client::new(application.clone());
    let history = storage.latest(source_scope()).await.unwrap().unwrap();
    let view = history_access::ReadView {
        grant: HistoryReadGrant {
            project: history.scope.project.clone(),
            session: history.scope.session,
            agent: 1,
            context_revision: 0,
            policy_revision: 0,
        },
        history,
    };
    let budget = PageBudget {
        items: sources.len(),
        bytes: MAX_MESSAGE_BATCH_BYTES,
    };
    let page = client
        .read_messages(&view, 0, budget)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(page.sources, sources);
    assert_eq!(page.messages, snapshot.sessions[&7].messages);
    assert_eq!(checks.get(), 2);
    assert!(matches!(
        client.read_messages(&view, 0, budget).await,
        Err(crate::Error::PermissionDenied(_))
    ));
    assert_eq!(checks.get(), 4);
    application.shutdown().await.unwrap();
}
