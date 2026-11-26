//! 日期与分页在候选截断前生效；只使用临时SQLite和本地来源权威。
mod common;
use common::*;
use next_knowledge::*;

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
