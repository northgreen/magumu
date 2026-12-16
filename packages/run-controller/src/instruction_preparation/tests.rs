use super::*;
use crate::*;
use composition_compat::ExportObject;
use futures_util::future::LocalBoxFuture;
use magumu_session_api::components::instruction_preparation::{
    InstructionPreparationBackend, InstructionPreparationService,
};
use std::{cell::RefCell, collections::BTreeMap, path::PathBuf, rc::Rc};
use tokio::sync::{Notify, oneshot};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Observed {
    Freeze(Id, PathBuf, PathBuf),
    Inherit(Id, Id),
    Release(Id),
}
#[derive(Clone, Default)]
struct Source {
    release_failures: Rc<std::cell::Cell<usize>>,
    calls: Rc<RefCell<Vec<Observed>>>,
    frozen: Rc<RefCell<BTreeMap<Id, usize>>>,
    failure: Rc<RefCell<Option<Error>>>,
    gate: Rc<RefCell<Option<oneshot::Receiver<()>>>>,
    entered: Rc<Notify>,
    cancel_registered: Rc<RefCell<Option<CancellationToken>>>,
}
impl InstructionPreparationBackend for Source {
    fn release(
        &self,
        session: Id,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>> {
        Box::pin(async move {
            self.calls.borrow_mut().push(Observed::Release(session));
            let remaining = self.release_failures.get();
            if remaining > 0 {
                self.release_failures.set(remaining - 1);
                return Ok(Err(Error::Io("instruction-release-failed".into())));
            }
            self.frozen.borrow_mut().remove(&session);
            Ok(Ok(()))
        })
    }
    fn freeze(
        &self,
        session: Id,
        scope: InstructionScope,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>> {
        Box::pin(async move {
            let workspace = PathBuf::try_from(scope.workspace)?;
            let active = PathBuf::try_from(scope.active)?;
            self.calls
                .borrow_mut()
                .push(Observed::Freeze(session, workspace, active));
            let gate = self.gate.borrow_mut().take();
            self.entered.notify_one();
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            if let Some(error) = self.failure.borrow_mut().take() {
                return Ok(Err(error));
            }
            let generation = self.calls.borrow().len();
            self.frozen
                .borrow_mut()
                .entry(session)
                .or_insert(generation);
            if let Some(cancel) = self.cancel_registered.borrow_mut().take() {
                cancel.cancel();
            }
            Ok(Ok(()))
        })
    }
    fn inherit(
        &self,
        session: Id,
        source: Id,
    ) -> LocalBoxFuture<'_, composition_compat::Result<Result<()>>> {
        Box::pin(async move {
            self.calls
                .borrow_mut()
                .push(Observed::Inherit(session, source));
            let Some(value) = self.frozen.borrow().get(&source).copied() else {
                return Ok(Err(Error::InvalidArguments(
                    "missing frozen source".into(),
                )));
            };
            self.frozen.borrow_mut().insert(session, value);
            Ok(Ok(()))
        })
    }
}
impl Source {
    async fn install(&self, application: &Application) {
        let source = self.clone();
        application
            .provide(
                InstructionPreparationService::contract(),
                move |owner, executor| {
                    let service = Rc::new(InstructionPreparationService::new(
                        Rc::new(source.clone()),
                    ));
                    Box::pin(async move { service.export(&executor, owner) })
                },
            )
            .await
            .unwrap();
    }
    fn hold(&self) -> oneshot::Sender<()> {
        let (release, gate) = oneshot::channel();
        *self.gate.borrow_mut() = Some(gate);
        release
    }
}
fn idle(engine: &mut Engine) {
    engine.controls.clear();
    engine.snapshot.agents.get_mut(&1).unwrap().current = None;
    engine.snapshot.sessions.insert(
        4,
        Session {
            id: 4,
            recovery: RecoveryState::default(),
            messages: vec![],
            summaries: vec![],
            context_tokens: 0,
            context_revision: 0,
        },
    );
}

#[tokio::test]
async fn destroy_preserves_drained_btw_until_instruction_release_succeeds() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            idle(&mut engine);
            let app = engine.client.application();
            engine.client.wait_ready().await.unwrap();
            let source = Source::default();
            source.install(&app).await;
            engine.prepare_restored_instructions().await.unwrap();
            engine.models.insert("test".into(), Rc::new(UnusedModel));
            let btw = engine.start_btw(1, "inspect".into()).await.unwrap();
            let session = engine.snapshot.subagents[&btw].agent.session;
            engine.controls[&btw].cancel.cancel();
            engine.worker(crate::runner::WorkerEvent::Done {
                run: btw,
                result: Err(Error::Cancelled),
            });
            assert!(engine.snapshot.subagents[&btw].drained);
            source.calls.borrow_mut().clear();
            source.release_failures.set(1);
            engine
                .begin_agent_lifecycle(1, AgentLifecycleOperation::Destroy)
                .unwrap();
            engine.checkpoints.clear();
            engine.settle_agent_lifecycles().await;
            let failed = &engine.snapshot.agent_lifecycle[&1];
            assert_eq!(failed.stage, AgentLifecycleStage::Finalization);
            assert_eq!(
                failed.error,
                Some(Error::Io("instruction-release-failed".into()))
            );
            assert_eq!(*source.calls.borrow(), [Observed::Release(4)]);
            assert!(engine.snapshot.agents.contains_key(&1));
            assert!(!engine.snapshot.retired_agents.contains_key(&1));
            assert!(engine.snapshot.subagents[&btw].drained);
            assert!(engine.snapshot.sessions.contains_key(&session));
            assert_eq!(engine.snapshot.run_sessions.get(&btw), Some(&session));
            assert!(source.frozen.borrow().contains_key(&session));
            engine
                .begin_agent_lifecycle(1, AgentLifecycleOperation::Destroy)
                .unwrap();
            engine.checkpoints.clear();
            engine.settle_agent_lifecycles().await;
            assert!(engine.snapshot.agent_lifecycle.is_empty());
            assert!(engine.snapshot.retired_agents.contains_key(&1));
            assert!(!engine.snapshot.subagents.contains_key(&btw));
            assert!(!engine.snapshot.sessions.contains_key(&session));
            assert!(!engine.snapshot.run_sessions.contains_key(&btw));
            assert!(source.frozen.borrow().is_empty());
            assert_eq!(
                *source.calls.borrow(),
                [
                    Observed::Release(4),
                    Observed::Release(4),
                    Observed::Release(session)
                ]
            );
            app.shutdown().await.unwrap();
        })
        .await;
}
fn create(root: &std::path::Path) -> Command {
    Command::CreateAgent {
        name: "new".into(),
        role: "reviewer".into(),
        model: String::new(),
        workspace: root.into(),
    }
}

#[tokio::test]
async fn instruction_freeze_optional_runtime_still_creates_agents() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            engine.client.wait_ready().await.unwrap();
            engine.prepare_restored_instructions().await.unwrap();
            assert!(!engine.instructions_required);
            let id =
                engine.prepared_command(create(root.path())).await.unwrap();
            assert!(engine.snapshot.agents.contains_key(&id));
            engine.client.application().shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn instruction_freeze_failure_preserves_error_and_publication() {
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let (mut engine, _, _registrations) = crate::approval::regressions::fixture(root.path());
        let app = engine.client.application();
        engine.client.wait_ready().await.unwrap();
        let source = Source::default();
        source.install(&app).await;
        engine.prepare_restored_instructions().await.unwrap();
        let expected = Error::PermissionDenied("frozen source rejected".into());
        *source.failure.borrow_mut() = Some(expected.clone());
        let sequence = engine.snapshot.sequence;
        let result = engine.prepared_command(create(root.path())).await;
        assert_eq!(result, Err(expected));
        assert_eq!(engine.snapshot.agents.len(), 1);
        assert!(engine.checkpoints.is_empty());
        assert!(engine.outgoing.is_empty());
        assert_eq!(engine.snapshot.sequence, sequence);
        let canonical = root.path().canonicalize().unwrap();
        assert!(source.calls.borrow().iter().any(|call| matches!(call, Observed::Freeze(_, workspace, active) if workspace == &canonical && active == &canonical)));
        assert_eq!(source.frozen.borrow().len(), 1);
        app.shutdown().await.unwrap();
    }).await;
}

#[tokio::test]
async fn instruction_freeze_parent_cancel_prevents_created_agent_and_journal() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            let app = engine.client.application();
            engine.client.wait_ready().await.unwrap();
            let source = Source::default();
            source.install(&app).await;
            engine.prepare_restored_instructions().await.unwrap();
            let release = source.hold();
            source.entered.notified().await;
            let parent = engine.controls[&3].cancel.clone();
            let mut ceiling = engine.snapshot.roles["reviewer"].clone();
            ceiling.manage = true;
            let request = crate::agent_creation::CreateAgentRequest {
                name: "child".into(),
                role: crate::agent_creation::RoleChoice::Existing {
                    name: "reviewer".into(),
                },
                model: String::new(),
                workspace: root.path().to_path_buf().into(),
            };
            let grant = crate::agent_creation::CreatedAgentGrant {
                creator: 1,
                source_execution: 2,
                ceiling,
            };
            let sequence = engine.snapshot.sequence;
            let creation =
                engine.create_independent_agent(request, Some(grant));
            let cancellation = async {
                source.entered.notified().await;
                parent.cancel();
                let _ = release.send(());
            };
            let (result, ()) = tokio::join!(creation, cancellation);
            assert_eq!(result, Err(Error::Cancelled));
            assert_eq!(engine.snapshot.agents.len(), 1);
            assert!(engine.snapshot.created_agents.is_empty());
            assert!(engine.checkpoints.is_empty());
            assert!(engine.outgoing.is_empty());
            assert_eq!(engine.snapshot.sequence, sequence);
            app.shutdown().await.unwrap();
        })
        .await;
}

struct UnusedModel;
#[tokio::test]
async fn instruction_freeze_registered_cancel_releases_before_return() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            engine.client.wait_ready().await.unwrap();
            let app = engine.client.application();
            let source = Source::default();
            source.install(&app).await;
            engine.prepare_restored_instructions().await.unwrap();
            let original = source.frozen.borrow().clone();
            for _ in 0..10 {
                let cancel = CancellationToken::new();
                *source.cancel_registered.borrow_mut() = Some(cancel.clone());
                assert_eq!(
                    engine
                        .command_create_agent_with_cancel(
                            "cancelled".into(),
                            "reviewer".into(),
                            String::new(),
                            root.path().into(),
                            cancel
                        )
                        .await,
                    Err(Error::Cancelled)
                );
                assert_eq!(*source.frozen.borrow(), original);
                assert!(matches!(
                    source.calls.borrow().last(),
                    Some(Observed::Release(_))
                ));
                assert_eq!(engine.snapshot.agents.len(), 1);
            }
            app.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn instruction_freeze_btw_done_preserves_snapshot_until_explicit_close() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            idle(&mut engine);
            engine.client.wait_ready().await.unwrap();
            let app = engine.client.application();
            let source = Source::default();
            source.install(&app).await;
            engine.prepare_restored_instructions().await.unwrap();
            let original = source.frozen.borrow()[&4];
            engine.models.insert("test".into(), Rc::new(UnusedModel));
            for _ in 0..10 {
                let run = engine.start_btw(1, "inspect".into()).await.unwrap();
                let session = engine.snapshot.subagents[&run].agent.session;
                engine.worker(crate::runner::WorkerEvent::Done {
                    run,
                    result: Ok(()),
                });
                assert_eq!(source.frozen.borrow()[&session], original);
                assert_eq!(source.frozen.borrow().len(), 2);
                engine
                    .prepared_command(Command::CloseBtw { run })
                    .await
                    .unwrap();
                assert_eq!(source.frozen.borrow().len(), 1);
                assert_eq!(source.frozen.borrow()[&4], original);
            }
            app.shutdown().await.unwrap();
        })
        .await;
}
#[tokio::test]
async fn instruction_freeze_rejection_leaves_real_journal_unchanged() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("journal");
            let (journal, snapshot) = Journal::open(&path).unwrap();
            let app = Application::new();
            app.start().await.unwrap();
            let source = Source::default();
            source.install(&app).await;
            let client = start_in_application(
                app.clone(),
                AgentSettings::demo(),
                BTreeMap::new(),
                Tools::default(),
                journal,
                snapshot,
            )
            .unwrap()
            .runtime;
            let before = client.durable_snapshot().await.unwrap();
            let expected = Error::InvalidArguments("freeze rejected".into());
            *source.failure.borrow_mut() = Some(expected.clone());
            assert_eq!(
                client.command(create(root.path())).await,
                Err(expected)
            );
            let after = client.durable_snapshot().await.unwrap();
            assert_eq!(after.sequence, before.sequence);
            assert!(after.agents.is_empty());
            assert!(after.sessions.is_empty());
            app.shutdown().await.unwrap();
            let (_, replayed) = Journal::open(&path).unwrap();
            assert!(replayed.agents.is_empty());
            assert!(replayed.sessions.is_empty());
        })
        .await;
}

impl Model for UnusedModel {
    fn generate(
        &self,
        _: ModelRequest,
        _: tokio::sync::mpsc::Sender<ModelEvent>,
        _: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        Box::pin(async { Err(Error::Cancelled) })
    }
}

#[tokio::test]
async fn instruction_freeze_clear_and_btw_inherit_while_new_agent_freezes() {
    tokio::task::LocalSet::new().run_until(async {
        let root = tempfile::tempdir().unwrap();
        let (mut engine, _, _registrations) = crate::approval::regressions::fixture(root.path());
        idle(&mut engine);
        let app = engine.client.application();
        engine.client.wait_ready().await.unwrap();
        let source = Source::default();
        source.install(&app).await;
        engine.prepare_restored_instructions().await.unwrap();
        assert_eq!(source.frozen.borrow().len(), 1);
        let generation = source.frozen.borrow()[&4];
        let mut current = 4;
        for _ in 0..20 {
            let old = current;
            current = engine.clear_session(1).await.unwrap();
            assert_eq!(source.calls.borrow().last(), Some(&Observed::Release(old)));
            assert_eq!(source.frozen.borrow().len(), 1);
            assert_eq!(source.frozen.borrow()[&current], generation);
        }
        engine.models.insert("test".into(), Rc::new(UnusedModel));
        let btw = engine.start_btw(1, "inspect".into()).await.unwrap();
        let session = engine.snapshot.subagents[&btw].agent.session;
        assert_eq!(source.calls.borrow().last(), Some(&Observed::Inherit(session, current)));
        assert_eq!(source.frozen.borrow()[&session], generation);
        engine.controls.remove(&btw).unwrap().cancel.cancel();
        engine.prepared_command(Command::CloseBtw { run: btw }).await.unwrap();
        assert_eq!(source.frozen.borrow().len(), 1);
        assert_eq!(source.frozen.borrow()[&current], generation);
        let created = engine.prepared_command(create(root.path())).await.unwrap();
        let independent = engine.snapshot.agents[&created].session;
        assert!(matches!(source.calls.borrow().last(), Some(Observed::Freeze(id, _, _)) if *id == independent));
        assert_ne!(source.frozen.borrow()[&independent], generation);
        for control in engine.controls.values() { control.cancel.cancel(); }
        app.shutdown().await.unwrap();
    }).await;
}

#[tokio::test]
async fn instruction_freeze_restore_prepares_existing_sessions_before_ready() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (mut engine, _, _registrations) =
                crate::approval::regressions::fixture(root.path());
            idle(&mut engine);
            engine.client.wait_ready().await.unwrap();
            engine.snapshot.tasks.clear();
            engine.snapshot.runs.clear();
            let snapshot = engine.snapshot.clone();
            engine.client.application().shutdown().await.unwrap();
            let app = Application::new();
            app.start().await.unwrap();
            let source = Source::default();
            source.install(&app).await;
            let client = start_in_application(
                app.clone(),
                AgentSettings::demo(),
                BTreeMap::new(),
                Tools::default(),
                Journal::memory(),
                snapshot,
            )
            .unwrap()
            .runtime;
            client.wait_ready().await.unwrap();
            assert_eq!(source.calls.borrow().len(), 1);
            assert!(matches!(
                &source.calls.borrow()[0],
                Observed::Freeze(4, _, _)
            ));
            assert!(
                client
                    .durable_snapshot()
                    .await
                    .unwrap()
                    .agents
                    .contains_key(&1)
            );
            app.shutdown().await.unwrap();
        })
        .await;
}

#[path = "tests/workspace.rs"]
mod workspace;
