//! 确定性检查点门：真实Authority排空，真实storage落盘，不模拟迁移事务
use composition_compat::{
    ComponentValue, ExportObject, GuestContext, Result, component_interface,
};
use composition_host::{Application, authority::Authority};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use tokio::sync::{Notify, watch};

#[derive(Clone, Debug, PartialEq, ComponentValue)]
#[component_value(name = "test.journal_gate_observation", version = 1)]
pub struct Observation {
    pub entered: u64,
    pub completed: Vec<u64>,
    pub exported: Vec<u64>,
    pub imported: Vec<u64>,
    pub policy: Vec<u64>,
}
struct State {
    armed: bool,
    observation: Observation,
}
pub struct Gate {
    state: RefCell<State>,
    entered: watch::Sender<u64>,
    release: Notify,
    importing: watch::Sender<u64>,
    release_import: Notify,
}
impl Gate {
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            state: RefCell::new(State {
                armed: false,
                observation: Observation {
                    entered: 0,
                    completed: vec![],
                    exported: vec![],
                    imported: vec![],
                    policy: vec![],
                },
            }),
            entered: watch::channel(0).0,
            release: Notify::new(),
            importing: watch::channel(0).0,
            release_import: Notify::new(),
        })
    }
    async fn before_append(&self, sequence: u64) {
        let armed = {
            let mut state = self.state.borrow_mut();
            std::mem::take(&mut state.armed)
        };
        if armed {
            self.state.borrow_mut().observation.entered = sequence;
            self.entered.send_replace(sequence);
            self.release.notified().await;
        }
    }
}

#[derive(composition_host::Component)]
pub struct GateControl {
    #[input]
    gate: Rc<Gate>,
}
#[component_interface(namespace = "test", name = "journal_gate", version = 1)]
impl GateControl {
    pub fn arm(&self) -> Result<()> {
        self.gate.state.borrow_mut().armed = true;
        self.gate.entered.send_replace(0);
        Ok(())
    }
    pub async fn entered(&self) -> Result<u64> {
        let mut changes = self.gate.entered.subscribe();
        loop {
            let sequence = *changes.borrow_and_update();
            if sequence != 0 {
                return Ok(sequence);
            }
            changes
                .changed()
                .await
                .map_err(|_| composition_compat::Error::Closed)?;
        }
    }
    pub fn release(&self) -> Result<()> {
        self.gate.release.notify_one();
        Ok(())
    }
    pub async fn imported(&self, sequence: u64) -> Result<()> {
        self.gate
            .state
            .borrow_mut()
            .observation
            .imported
            .push(sequence);
        self.gate.importing.send_replace(sequence);
        self.gate.release_import.notified().await;
        Ok(())
    }
    pub async fn importing(&self) -> Result<u64> {
        let mut changes = self.gate.importing.subscribe();
        loop {
            let sequence = *changes.borrow_and_update();
            if sequence != 0 {
                return Ok(sequence);
            }
            changes
                .changed()
                .await
                .map_err(|_| composition_compat::Error::Closed)?;
        }
    }
    pub fn release_import(&self) -> Result<()> {
        self.gate.release_import.notify_one();
        Ok(())
    }
    pub fn policy(&self, sequence: u64) -> Result<()> {
        self.gate
            .state
            .borrow_mut()
            .observation
            .policy
            .push(sequence);
        Ok(())
    }
    pub fn observation(&self) -> Result<Observation> {
        Ok(self.gate.state.borrow().observation.clone())
    }
}

struct GatedJournal {
    app: Application,
    gate: Rc<Gate>,
}
#[component_interface(namespace = "agent", name = "journal", version = 3)]
impl GatedJournal {
    pub async fn append(
        &self,
        snapshot: magumu_run_controller::Snapshot,
        message_bases: Option<BTreeMap<String, usize>>,
    ) -> Result<magumu_run_controller::Result<()>> {
        self.gate.before_append(snapshot.sequence).await;
        // 真实文件与独占锁仍归生产storage；门只控制进入写入的时刻。
        let scope = self
            .app
            .scope_root(
                "gated-journal-storage",
                vec!["agent.journal_storage/v3".into()],
            )
            .await?;
        let identity = composition_compat::InterfaceId {
            namespace: "agent".into(),
            name: "journal_storage".into(),
            major: 3,
        };
        let object = scope.require(&identity.key()).await?;
        let client =
            GatedJournalClient::new_at(object, scope.context(), identity)?;
        let sequence = snapshot.sequence;
        let result = client.append(snapshot, message_bases).await;
        let cleanup = scope.close().await;
        let result = result?;
        cleanup?;
        if result.is_ok() {
            self.gate
                .state
                .borrow_mut()
                .observation
                .completed
                .push(sequence);
        }
        Ok(result)
    }
}

#[derive(Clone, ComponentValue)]
#[component_value(name = "agent.journal_state", version = 1)]
struct JournalState {
    version: String,
    sequence: u64,
}

pub async fn install(
    app: &Application,
    owner: GuestContext,
    gate: Rc<Gate>,
) -> (Authority, composition_compat::Object) {
    assert_eq!(
        GatedJournal::contract().fingerprint().unwrap(),
        magumu_run_controller::components::journal::contract()
            .fingerprint()
            .unwrap(),
        "门控服务必须使用完整生产append契约"
    );
    app.install::<GateControl>(GateControlInputs { gate: gate.clone() })
        .await
        .unwrap();
    let source = Rc::new(GatedJournal {
        app: app.clone(),
        gate: gate.clone(),
    })
    .export(&app.executor(), owner.clone())
    .unwrap();
    let authority = Authority::new(vec![source], move |_| {
        let gate = gate.clone();
        Box::pin(async move {
            let sequence = {
                let mut state = gate.state.borrow_mut();
                let sequence =
                    state.observation.completed.last().copied().unwrap_or(0);
                state.observation.exported.push(sequence);
                sequence
            };
            JournalState {
                version: "journal-v2026".into(),
                sequence,
            }
            .into_value()
        })
    })
    .unwrap();
    authority
        .install_facade(app, &owner, "journal", vec![])
        .await
        .unwrap();
    let control = authority
        .control(&app.executor(), owner, "journal")
        .unwrap();
    (authority, control)
}

pub async fn status(
    control: &composition_compat::Object,
    context: &GuestContext,
) -> composition_host::authority::AuthorityStatus {
    composition_host::authority::AuthorityStatus::from_value(
        control.invoke(context, "status", vec![]).await.unwrap(),
    )
    .unwrap()
}

pub async fn wait_quiesced(
    control: &composition_compat::Object,
    context: &GuestContext,
) {
    loop {
        let status = status(control, context).await;
        if status.quiesced {
            assert_eq!(
                status.in_flight, 1,
                "真正的Authority正在排空挂起append"
            );
            return;
        }
        tokio::task::yield_now().await;
    }
}

pub fn source() -> &'static str {
    include_str!("openness_journal_gate.lua")
}
