//! 生成拥有真实会话和稳定来源的非空恢复保护快照。
use super::*;
use crate::{ProjectIdentity, SourceEntry};

pub(super) struct RestoredFixture {
    pub snapshot: Snapshot,
    pub agent: Id,
    pub history: Message,
    source: SourceEntry,
}

impl RestoredFixture {
    pub(super) fn assert_snapshot(&self, snapshot: &Snapshot, held: bool) {
        let session = snapshot.agents[&self.agent].session;
        let session = &snapshot.sessions[&session];
        assert_eq!(session.messages.first(), Some(&self.history));
        assert_eq!(session.recovery.sources.first(), Some(&self.source));
        let expected = if held {
            vec![self.source.reference.message]
        } else {
            vec![]
        };
        assert_eq!(session.recovery.restored, expected);
    }
}

pub(super) async fn seed(root: &Path, prefix: &str) -> Result<RestoredFixture> {
    let app = Application::new();
    let mut client = None;
    let observed = tokio::time::timeout(Duration::from_secs(1), async {
        app.start()
            .await
            .map_err(|error| Error::Protocol(error.to_string()))?;
        let model: Rc<dyn Model> = Rc::new(DemoModel);
        let started = start_in_application(
            app.clone(),
            AgentSettings::demo(),
            BTreeMap::from([("test".into(), model)]),
            Tools::in_application(app.clone()),
            Journal::memory(),
            Snapshot::default(),
        )?
        .client;
        client = Some(started.clone());
        let agent = started
            .command(Command::CreateAgent {
                name: prefix.into(),
                role: "implementer".into(),
                model: "test".into(),
                workspace: root.into(),
            })
            .await?;
        Ok::<_, Error>((started.snapshot().await?, agent))
    })
    .await;

    if !matches!(&observed, Ok(Ok(_))) {
        app.cancellation().cancel();
    }
    let closed = match &client {
        Some(client) => Some(
            tokio::time::timeout(Duration::from_secs(1), client.shutdown())
                .await,
        ),
        None => None,
    };
    if matches!(&closed, Some(Err(_)) | Some(Ok(Err(_)))) {
        app.cancellation().cancel();
    }
    let app_closed =
        tokio::time::timeout(Duration::from_secs(1), app.shutdown()).await;
    drop(client);
    app_closed
        .map_err(|_| Error::Protocol("Seed 应用关闭超时".into()))?
        .map_err(|error| Error::Protocol(error.to_string()))?;
    if let Some(closed) = closed {
        closed.map_err(|_| Error::Protocol("Seed 协调器关闭超时".into()))??;
    }
    assert_eq!(app.executor().live_endpoints(), 0);
    let (mut snapshot, agent) =
        observed.map_err(|_| Error::Protocol("Seed 创建超时".into()))??;
    assert!(snapshot.runs.is_empty());
    assert!(snapshot.turns.is_empty());
    let session_id = snapshot.agents[&agent].session;
    let session = snapshot.sessions.get_mut(&session_id).unwrap();
    assert!(session.messages.is_empty());
    let history = Message::text("user", format!("{prefix}恢复原文"));
    session.messages.push(history.clone());
    session.recovery.project = ProjectIdentity::session_workspace(root);
    session
        .recovery
        .synchronize(session_id, &session.messages)
        .map_err(|error| {
            Error::Protocol(format!("恢复来源同步失败：{error:?}"))
        })?;
    let source = session
        .recovery
        .sources
        .first()
        .cloned()
        .ok_or_else(|| Error::Protocol("同步后缺少恢复来源".into()))?;
    session.recovery.restored.push(source.reference.message);
    Ok(RestoredFixture {
        snapshot,
        agent,
        history,
        source,
    })
}
