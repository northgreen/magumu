//! 日期与分页在候选截断前生效；只使用临时SQLite和本地来源权威。
mod common;
use common::*;
use magumu_knowledge::*;

#[test]
fn original_date_predicates_precede_page_truncation_and_visible_dedup() {
    let root = tempfile::tempdir().unwrap();
    let (store, _) = common::store(&root.path().join("original-dates.db"));
    let mut sources = Vec::new();
    for index in 0..4 {
        let mut reference = source();
        reference.message = format!("message-{index}");
        let original = Original {
            source: reference.clone(),
            payload: serde_json::json!({"utc_ms":index}).to_string(),
            search_text: "needle archive".into(),
            owner: "reader".into(),
            task: None,
            dependencies: vec![],
        };
        store.index_original(&original).unwrap();
        sources.push(reference);
    }
    let hits = store
        .search_originals_filtered(
            "reader",
            "needle",
            1,
            &sources[..1],
            Some(ArchiveKind::Message),
            |original| {
                let payload: serde_json::Value =
                    serde_json::from_str(&original.payload)?;
                Ok(payload["utc_ms"].as_u64() == Some(3))
            },
        )
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].source, sources[3]);
    store.delete_source("reader", &sources[3]).unwrap();
    let hits = store
        .search_originals_filtered(
            "reader",
            "needle",
            1,
            &sources[..1],
            Some(ArchiveKind::Message),
            |original| {
                let payload: serde_json::Value =
                    serde_json::from_str(&original.payload)?;
                Ok(payload["utc_ms"].as_u64() == Some(3))
            },
        )
        .unwrap();
    assert!(hits.is_empty());
}

#[test]
fn dates_and_offsets_preserve_order_and_unknown_dates_stay_unknown() {
    let root = tempfile::tempdir().unwrap();
    let (store, _) = common::store(&root.path().join("dates.db"));
    let mut entries = Vec::new();
    for index in 0..4 {
        entries.push(
            store
                .write("reader", memory(&format!("needle {index}")))
                .unwrap(),
        );
    }
    let first_time = entries[0].recorded_at_ms.unwrap();
    let mut search = query("needle");
    search.limit = 1;
    search.offset = 1;
    search.selection.from_ms = Some(first_time);
    let page = store.search("reader", search.clone(), None, None).unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].entry.id, entries[1].id);
    search.visible = vec![entries[0].id];
    let page = store.search("reader", search.clone(), None, None).unwrap();
    assert_eq!(page[0].entry.id, entries[2].id);
    search.selection.to_ms = Some(first_time - 1);
    assert!(
        store
            .search("reader", search, None, None)
            .unwrap()
            .is_empty()
    );

    let mut old = serde_json::to_value(&entries[0]).unwrap();
    old.as_object_mut().unwrap().remove("recorded_at_ms");
    let old: Entry = serde_json::from_value(old).unwrap();
    assert_eq!(old.recorded_at_ms, None);
    let selection = SearchSelection {
        from_ms: Some(0),
        ..Default::default()
    };
    assert!(!selection.permits(&old));
    assert!(SearchSelection::default().permits(&old));
    drop(store);
    let (restored, _) = common::store(&root.path().join("dates.db"));
    assert_eq!(restored.get("reader", entries[0].id).unwrap(), entries[0]);
}
