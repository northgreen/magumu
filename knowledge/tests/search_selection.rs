//! 来源与note归属先于词法/向量候选截断，排除项不能挤掉limit=1的结果。
mod common;
use common::*;
use magumu_knowledge::*;

#[tokio::test]
async fn source_scope_and_visibility_precede_lexical_and_vector_limits() {
    let (store, _) = store(std::path::Path::new(":memory:"));
    let identity = VectorIdentity {
        model: "local".into(),
        dimensions: 2,
        generation: 1,
    };
    for index in 0..501 {
        let mut draft = memory("needle");
        draft.kind = EntryKind::Note {
            session: Some("foreign".into()),
            condition: None,
        };
        let entry = store.write("reader", draft).unwrap();
        store
            .index_vector(
                "reader",
                entry.id,
                entry.revision,
                &identity,
                &[1.0, 0.0],
            )
            .unwrap();
        assert_eq!(entry.id, index + 1);
    }
    let memory = store.write("reader", memory("needle")).unwrap();
    let mut note = common::memory("needle");
    note.kind = EntryKind::Note {
        session: Some("scope".into()),
        condition: None,
    };
    let note = store.write("reader", note).unwrap();
    for entry in [&memory, &note] {
        store
            .index_vector(
                "reader",
                entry.id,
                entry.revision,
                &identity,
                &[0.9, 0.1],
            )
            .unwrap();
    }
    let mut query = query("needle");
    query.limit = 1;
    query.selection = SearchSelection {
        kinds: Some(vec![SearchKind::Memory]),
        note_scope: Some("scope".into()),
        ..Default::default()
    };
    assert_eq!(
        store.search("reader", query.clone(), None, None).unwrap()[0]
            .entry
            .id,
        memory.id
    );
    let vector_hits = store
        .search_vector_async(
            "reader",
            query.clone(),
            identity.clone(),
            vec![1.0, 0.0],
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(vector_hits[0].entry.id, memory.id);
    query.selection.kinds = Some(vec![SearchKind::Note]);
    assert_eq!(
        store.search("reader", query.clone(), None, None).unwrap()[0]
            .entry
            .id,
        note.id
    );
    let vector_hits = store
        .search_vector_async(
            "reader",
            query.clone(),
            identity,
            vec![1.0, 0.0],
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(vector_hits[0].entry.id, note.id);
    query.visible = vec![note.id];
    assert!(
        store
            .search("reader", query, None, None)
            .unwrap()
            .is_empty()
    );
}
