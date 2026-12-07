#![allow(dead_code)]
use magumu_knowledge::*;
use std::{cell::Cell, rc::Rc};

pub struct Authority(pub Cell<bool>);
impl SourceAuthority for Authority {
    fn permits(&self, principal: &str, source: &SourceRef) -> bool {
        principal == "reader" && self.0.get() && source.revision == 1
    }
}
pub fn project() -> ProjectIdentity {
    ProjectIdentity {
        repository: "registered-repository-01".into(),
        scope: "shared-facts".into(),
    }
}
pub fn source() -> SourceRef {
    SourceRef {
        project: project(),
        session: "session-a".into(),
        message: "message-a".into(),
        part: Some("part-a".into()),
        call: None,
        revision: 1,
        digest: "sha256:synthetic".into(),
    }
}
pub fn memory(text: &str) -> Draft {
    Draft {
        kind: EntryKind::Memory(Category::Architecture),
        content: text.into(),
        sources: vec![source()],
    }
}
pub fn store(path: &std::path::Path) -> (KnowledgeStore, Rc<Authority>) {
    let authority = Rc::new(Authority(Cell::new(true)));
    let store =
        KnowledgeStore::open(path, project(), authority.clone()).unwrap();
    (store, authority)
}
pub fn query(text: &str) -> SearchQuery {
    SearchQuery {
        offset: 0,
        text: text.into(),
        limit: 20,
        visible: Vec::new(),
        selection: SearchSelection::default(),
    }
}
pub struct TestClock(pub Cell<u64>);
impl Clock for TestClock {
    fn now_ms(&self) -> u64 {
        self.0.get()
    }
}
pub fn config() -> MaintenanceConfig {
    MaintenanceConfig {
        task_models: Default::default(),
        enabled: true,
        jobs: MaintenanceJobs::default(),
        model: "script-only".into(),
        schedule_ms: 20,
        lease_ms: 30,
        window_ms: 1000,
        max_request_tokens: 128,
        window_tokens: 1024,
        window_money_micros: Some(1024),
        price_per_million_micros: Some(1_000_000),
    }
}
