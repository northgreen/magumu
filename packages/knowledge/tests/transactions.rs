mod common;
use common::*;
use magumu_knowledge::*;
use std::{cell::Cell, rc::Rc};

#[test]
fn facts_revisions_restart_conflicts_and_atomic_merge() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("knowledge.sqlite");
    let (db, _) = store(&path);
    let first = db.write("reader", memory("SQLite transactions")).unwrap();
    let second = db.write("reader", memory("SQLite atomic updates")).unwrap();
    let updated = db
        .update("reader", first.id, 1, memory("SQLite current"))
        .unwrap();
    assert_eq!(updated.revision, 2);
    assert_eq!(db.revisions("reader", first.id).unwrap().len(), 2);
    assert_eq!(
        db.update("reader", first.id, 1, memory("stale")),
        Err(Error::Conflict)
    );
    assert_eq!(
        db.merge(
            "reader",
            vec![(first.id, 1), (second.id, 1)],
            memory("merged")
        ),
        Err(Error::Conflict)
    );
    assert_eq!(
        db.get("reader", second.id).unwrap().state,
        EntryState::Active
    );
    let merged = db
        .merge(
            "reader",
            vec![(first.id, 2), (second.id, 1)],
            memory("merged SQLite"),
        )
        .unwrap();
    assert_eq!(
        db.get("reader", first.id).unwrap().state,
        EntryState::Superseded(merged.id)
    );
    assert_eq!(
        db.search("reader", query("SQLite"), None, None)
            .unwrap()
            .len(),
        1
    );
    drop(db);
    let (db, _) = store(&path);
    assert_eq!(db.get("reader", merged.id).unwrap(), merged);
    assert_eq!(db.revisions("reader", first.id).unwrap().len(), 3);
}

#[test]
fn cross_project_and_live_authorization_precede_previews() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let (db, authority) = store(&path);
    let entry = db.write("reader", memory("private SQLite")).unwrap();
    let other = ProjectIdentity {
        repository: "other".into(),
        scope: "shared-facts".into(),
    };
    assert!(matches!(
        KnowledgeStore::open(&path, other, authority.clone()),
        Err(Error::Denied)
    ));
    assert_eq!(db.get("intruder", entry.id), Err(Error::Denied));
    authority.0.set(false);
    assert!(
        db.search("reader", query("private"), None, None)
            .unwrap()
            .is_empty()
    );
    assert_eq!(db.get("reader", entry.id), Err(Error::Denied));
    assert_eq!(
        db.update("reader", entry.id, 1, memory("overwrite")),
        Err(Error::Denied)
    );
    authority.0.set(true);
    assert_eq!(
        db.get("reader", entry.id).unwrap().content,
        "private SQLite"
    );
}

struct VectorModel {
    identity: VectorIdentity,
}
impl Embedding for VectorModel {
    fn identity(&self) -> VectorIdentity {
        self.identity.clone()
    }
    fn embed(&self, _: &str) -> Result<Vec<f32>> {
        Ok(vec![1., 0.])
    }
}
fn vector_model(generation: u64) -> VectorModel {
    VectorModel {
        identity: VectorIdentity {
            model: "local-test".into(),
            dimensions: 2,
            generation,
        },
    }
}

#[test]
fn vector_generation_content_updates_and_archival_invalidate_hits() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = store(&dir.path().join("db"));
    let entry = db.write("reader", memory("original content")).unwrap();
    let embedding = vector_model(1);
    db.index_vector("reader", entry.id, 1, &embedding.identity(), &[1., 0.])
        .unwrap();
    assert_eq!(
        db.search("reader", query("meaning"), Some(&embedding), None)
            .unwrap()
            .len(),
        1
    );
    assert!(
        db.search("reader", query("meaning"), Some(&vector_model(2)), None)
            .unwrap()
            .is_empty()
    );
    assert!(
        db.index_vector(
            "reader",
            entry.id,
            1,
            &embedding.identity(),
            &[f32::NAN, 0.]
        )
        .is_err()
    );
    let entry = db
        .update("reader", entry.id, 1, memory("replacement content"))
        .unwrap();
    assert!(
        db.search("reader", query("meaning"), Some(&embedding), None)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        db.index_vector(
            "reader",
            entry.id,
            1,
            &embedding.identity(),
            &[1., 0.]
        ),
        Err(Error::Conflict)
    );
    db.transition("reader", entry.id, 2, EntryState::Archived)
        .unwrap();
    assert!(
        db.search("reader", query("replacement"), None, None)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        db.index_vector(
            "reader",
            entry.id,
            3,
            &embedding.identity(),
            &[1., 0.]
        ),
        Err(Error::Conflict)
    );
}

struct RevokingReranker(Rc<Authority>);
impl Reranker for RevokingReranker {
    fn rank(&self, _: &str, candidates: &[Entry]) -> Result<Vec<u64>> {
        assert_eq!(candidates.len(), 1);
        self.0.0.set(false);
        Ok(vec![candidates[0].id])
    }
}
#[test]
fn reranker_cannot_leak_after_revocation_and_visible_entries_are_filtered() {
    let dir = tempfile::tempdir().unwrap();
    let (db, authority) = store(&dir.path().join("db"));
    let entry = db.write("reader", memory("visible secret")).unwrap();
    let mut visible = query("visible");
    visible.visible = vec![entry.id];
    assert!(db.search("reader", visible, None, None).unwrap().is_empty());
    let reranker = RevokingReranker(authority);
    assert!(
        db.search("reader", query("secret"), None, Some(&reranker))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn deleted_source_tombstone_covers_reindex_and_future_revision() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let (db, _) = store(&path);
    let entry = db.write("reader", memory("erase private fact")).unwrap();
    let embedding = vector_model(1);
    db.index_vector("reader", entry.id, 1, &embedding.identity(), &[1., 0.])
        .unwrap();
    db.delete_source("reader", &source()).unwrap();
    assert_eq!(db.get("reader", entry.id), Err(Error::NotFound));
    assert_eq!(
        db.write("reader", memory("resurrect")),
        Err(Error::DeletedSource)
    );
    assert!(
        db.search("reader", query("meaning"), Some(&embedding), None)
            .unwrap()
            .is_empty()
    );
    drop(db);
    let (db, _) = store(&path);
    assert_eq!(
        db.write("reader", memory("resurrect")),
        Err(Error::DeletedSource)
    );
}

#[test]
fn smart_note_state_changes_and_chinese_exact_search() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = store(&dir.path().join("db"));
    let draft = Draft {
        kind: EntryKind::Note {
            session: Some("worktree-a".into()),
            condition: Some(
                r#"{"checker":"issue_closed","arguments":{"id":"12"}}"#.into(),
            ),
        },
        content: "检查组件契约完成情况".into(),
        sources: vec![source()],
    };
    let note = db.write("reader", draft.clone()).unwrap();
    assert_eq!(note.state, EntryState::Pending);
    assert_eq!(
        db.search("reader", query("契约"), None, None)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        db.search("reader", query("组件契约"), None, None)
            .unwrap()
            .len(),
        1
    );
    assert!(
        db.transition("reader", note.id, 1, EntryState::Archived)
            .is_err()
    );
    let ready = db
        .transition("reader", note.id, 1, EntryState::Ready)
        .unwrap();
    let changed = db.update("reader", note.id, ready.revision, draft).unwrap();
    assert_eq!(changed.state, EntryState::Pending);
    let dismissed = db
        .transition("reader", note.id, changed.revision, EntryState::Dismissed)
        .unwrap();
    assert_eq!(dismissed.state, EntryState::Dismissed);
    assert!(
        db.search("reader", query("契约"), None, None)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn schema_future_version_and_invalid_drafts_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("future");
    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.pragma_update(None, "user_version", 4).unwrap();
    drop(raw);
    assert!(matches!(
        KnowledgeStore::open(
            &path,
            project(),
            Rc::new(Authority(Cell::new(true)))
        ),
        Err(Error::Invalid(_))
    ));
    let (db, _) = store(&dir.path().join("db"));
    assert!(matches!(
        db.write("reader", memory("")),
        Err(Error::Invalid(_))
    ));
    let mut draft = memory("source required");
    draft.sources.clear();
    assert!(matches!(db.write("reader", draft), Err(Error::Invalid(_))));
    assert!(matches!(
        db.search(
            "reader",
            SearchQuery {
                limit: 101,
                ..query("a")
            },
            None,
            None
        ),
        Err(Error::Invalid(_))
    ));
}

struct AnyRevision;
impl SourceAuthority for AnyRevision {
    fn permits(&self, _: &str, _: &SourceRef) -> bool {
        true
    }
}
#[test]
fn source_tombstone_blocks_new_digest_and_revision_even_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let store =
        KnowledgeStore::open(&path, project(), Rc::new(AnyRevision)).unwrap();
    store.write("reader", memory("original")).unwrap();
    store.delete_source("reader", &source()).unwrap();
    drop(store);
    let store =
        KnowledgeStore::open(&path, project(), Rc::new(AnyRevision)).unwrap();
    let mut draft = memory("future source content");
    draft.sources[0].revision = 42;
    draft.sources[0].digest = "sha256:new-bytes".into();
    assert_eq!(store.write("reader", draft), Err(Error::DeletedSource));
}
