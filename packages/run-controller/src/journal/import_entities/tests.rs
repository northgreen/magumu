//! 临时数据库中的真实实体恢复与代次回滚。
mod fixtures;
mod invalid_types;
mod required;
use super::super::entities::EntityJournal;
use super::*;
use fixtures::{equivalent, fixture};
use std::io::{BufReader, Cursor};

fn encoded(snapshot: &crate::Snapshot) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(snapshot).unwrap();
    bytes.push(b'\n');
    bytes
}

fn import(
    journal: &mut EntityJournal,
    bytes: &[u8],
    capacity: usize,
) -> Result<bool> {
    let mut reader = BufReader::with_capacity(capacity, Cursor::new(bytes));
    journal.import_record(|sink| import_record(&mut reader, sink))
}

#[test]
fn last_complete_root_removes_members_and_changes_nested_fields() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("entities.sqlite");
    let (mut journal, _) = EntityJournal::open(&path).unwrap();
    let first = fixture("原文汉🦀\\\n", 1);
    let mut second = first.clone();
    second.sequence = 2;
    second.next_id = 1000;
    second.sessions.remove(&8);
    second.runs.remove(&12);
    second.notices.remove(0);
    second.sessions.get_mut(&7).unwrap().messages.reverse();
    second.sessions.get_mut(&7).unwrap().recovery.materialized = None;
    second.runs.get_mut(&11).unwrap().text = "新正文".into();
    let mut bytes = encoded(&first);
    bytes.extend_from_slice(&encoded(&second));
    let mut reader = BufReader::with_capacity(7, Cursor::new(bytes));
    for expected in [&first, &second] {
        assert!(
            journal
                .import_record(|sink| import_record(&mut reader, sink))
                .unwrap()
        );
        equivalent(expected, &journal.restore().unwrap());
    }
    assert!(
        !journal
            .import_record(|sink| import_record(&mut reader, sink))
            .unwrap()
    );
    drop(journal);
    let (_, restored) = EntityJournal::open(&path).unwrap();
    equivalent(&second, &restored);
}

#[test]
fn generated_unicode_chunks_restore_exact_nested_state() {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&directory.path().join("unicode.sqlite")).unwrap();
    let mut seed = 20261212u64;
    for index in 0..12 {
        let mut text = String::from("汉🦀\\\"\n");
        for _ in 0..(4000 + index * 101) {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            if let Some(character) = char::from_u32((seed % 0x110000) as u32) {
                text.push(character);
            }
        }
        let snapshot = fixture(&text, index as u64);
        let bytes = encoded(&snapshot);
        let mut reader =
            BufReader::with_capacity(index + 1, Cursor::new(bytes));
        assert!(
            journal
                .import_record(|sink| import_with_limits(
                    &mut reader,
                    sink,
                    Limits {
                        depth: 128,
                        key_bytes: 1024,
                        scalar_bytes: 128,
                        chunk_bytes: index + 1,
                    }
                ))
                .unwrap()
        );
        equivalent(&snapshot, &journal.restore().unwrap());
    }
}

#[test]
fn duplicate_root_nested_and_skipped_keys_fail_atomically() {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&directory.path().join("duplicates.sqlite"))
            .unwrap();
    let old = fixture("保留", 7);
    assert!(import(&mut journal, &encoded(&old), 3).unwrap());
    for bytes in [
        b"{\"sequence\":1,\"\\u0073equence\":2,\"next_id\":3}\n".as_slice(),
        concat!(
            "{\"sequence\":1,\"next_id\":3,",
            "\"sessions\":{\"7\":{\"id\":7,\"id\":8}}}\n"
        )
        .as_bytes(),
        b"{\"sequence\":1,\"next_id\":3,\"notices\":[{\"a\":1,\"a\":2}]}\n",
        b"{\"sequence\":1,\"next_id\":3,\"components\":[{\"a\":1,\"a\":2}]}\n",
        b"{\"sequence\":1,\"next_id\":3,\"roles\":{\"a\":{},\"\\u0061\":{}}}\n",
    ] {
        assert!(import(&mut journal, bytes, 1).is_err());
        equivalent(&old, &journal.restore().unwrap());
    }
}

#[test]
fn tail_fragments_and_bad_complete_line_preserve_old_root_and_source() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.jsonl");
    let (mut journal, _) =
        EntityJournal::open(&directory.path().join("rollback.sqlite")).unwrap();
    let old = fixture("旧文", 3);
    let next = encoded(&fixture("新🦀文", 4));
    assert!(import(&mut journal, &encoded(&old), 5).unwrap());
    let cuts = [0, 1, 10, next.len() / 2, next.len() - 1];
    for cut in cuts {
        std::fs::write(&source, &next[..cut]).unwrap();
        let mut reader = BufReader::new(std::fs::File::open(&source).unwrap());
        assert!(
            !journal
                .import_record(|sink| import_record(&mut reader, sink))
                .unwrap()
        );
        equivalent(&old, &journal.restore().unwrap());
        assert_eq!(std::fs::read(&source).unwrap(), next[..cut]);
    }
    let bad = b"{\"sequence\":9,\"next_id\":10,\"notices\":[\"new\",]}\n";
    std::fs::write(&source, bad).unwrap();
    let mut reader = BufReader::new(std::fs::File::open(&source).unwrap());
    assert!(
        journal
            .import_record(|sink| import_record(&mut reader, sink))
            .is_err()
    );
    equivalent(&old, &journal.restore().unwrap());
    assert_eq!(std::fs::read(&source).unwrap(), bad);
}

#[test]
fn required_ids_unknown_fields_and_wrong_collection_shapes_fail() {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&directory.path().join("shape.sqlite")).unwrap();
    for bytes in [
        b"{\"next_id\":3}\n".as_slice(),
        b"{\"sequence\":1}\n",
        b"{\"sequence\":1,\"next_id\":3,\"future\":[]}\n",
        b"{\"sequence\":1,\"next_id\":3,\"sessions\":[]}\n",
        b"{\"sequence\":1,\"next_id\":3,\"notices\":{}}\n",
        b"{\"sequence\":1,\"next_id\":3,\"sessions\":{\"7\":{}}}\n",
        b"{\"sequence\":1,\"next_id\":3,\"runs\":{\"7\":{\"id\":7}}}\n",
        b"{\"sequence\":1,\"next_id\":3,\"agents\":{\"word\":{}}}\n",
    ] {
        assert!(import(&mut journal, bytes, 2).is_err());
    }
}

#[test]
fn small_defaults_restore_legacy_session_and_root() {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&directory.path().join("defaults.sqlite")).unwrap();
    let mut value = serde_json::to_value(crate::Snapshot::default()).unwrap();
    value["sequence"] = 1.into();
    value["next_id"] = 9.into();
    value["sessions"] = serde_json::json!({"7": {
        "id": 70, "messages": [], "summaries": [],
        "context_tokens": 0, "context_revision": 0,
    }});
    let mut bytes = serde_json::to_vec(&value).unwrap();
    bytes.push(b'\n');
    assert!(import(&mut journal, &bytes, 1).unwrap());
    let restored = journal.restore().unwrap();
    assert_eq!(restored.sessions[&7].id, 70);
    assert!(restored.sessions[&7].messages.is_empty());
    assert!(restored.sessions[&7].recovery.materialized.is_none());
    assert_eq!(restored.sessions[&7].context_revision, 0);
}

#[test]
fn string_map_keys_and_json_pointer_paths_keep_exact_identity() {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&directory.path().join("keys.sqlite")).unwrap();
    let mut snapshot = fixture("内容", 2);
    let key = "role/汉~🦀\"";
    snapshot.roles.insert(
        key.into(),
        serde_json::from_value(
            serde_json::json!({"name": key, "system_prompt": "规则"}),
        )
        .unwrap(),
    );
    snapshot
        .lua_tools
        .push(magumu_session_api::LuaToolDefinition {
            name: "identity".into(),
            description: "fixture".into(),
            source: "return function(x) return x end".into(),
            input: serde_json::json!({
                "a/b": {"v": "first"}, "a~1b": {"v": "second"},
                "a": {"b": {"v": "third"}}, "": {"v": "empty"},
            }),
            output: serde_json::json!({"type": "object"}),
        });
    assert!(import(&mut journal, &encoded(&snapshot), 1).unwrap());
    equivalent(&snapshot, &journal.restore().unwrap());
    let stored: String = journal
        .connection()
        .query_row(
            "SELECT k FROM entities WHERE namespace='roles'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, serde_json::to_string(key).unwrap());
    let numeric: String = journal
        .connection()
        .query_row(
            "SELECT k FROM entities WHERE namespace='run_sessions' ORDER BY k",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(numeric, "11");
}

#[test]
fn raw_leaf_excludes_parent_punctuation_and_keeps_inner_whitespace() {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&directory.path().join("raw.sqlite")).unwrap();
    let leaf = concat!(
        "{ \"name\":\"fixture\", \"description\":\"test\",",
        " \"source\":\"return function(x) return x end\",",
        " \"input\" : {\"schema\" : [ 1 , {\"text\":\"raw\\n\"} ] },",
        " \"output\":{} }"
    );
    let snapshot = crate::Snapshot {
        sequence: 1,
        next_id: 3,
        notices: vec!["end".into()],
        ..Default::default()
    };
    let bytes = String::from_utf8(encoded(&snapshot)).unwrap().replace(
        "\"lua_tools\":[]",
        &format!("\"lua_tools\":[ \t{leaf} \r ]"),
    );
    assert!(import(&mut journal, bytes.as_bytes(), 2).unwrap());
    let raw: Vec<u8> = journal
        .connection()
        .query_row(
            "SELECT body FROM entity_chunks WHERE namespace='lua_tools'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(raw, leaf.as_bytes());
    let string: Vec<u8> = journal
        .connection()
        .query_row(
            "SELECT body FROM entity_chunks WHERE namespace='notices'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(string, b"\"end\"");
}

#[test]
fn storage_failure_propagates_and_rolls_back_head() {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&directory.path().join("failure.sqlite")).unwrap();
    let old = fixture("保留", 3);
    assert!(import(&mut journal, &encoded(&old), 1).unwrap());
    journal
        .connection()
        .execute_batch(
            "CREATE TEMP TRIGGER fail_import BEFORE INSERT ON main.entities
         WHEN new.namespace='notices'
         BEGIN SELECT RAISE(ABORT,'injected import failure'); END;",
        )
        .unwrap();
    let error =
        import(&mut journal, &encoded(&fixture("变化", 4)), 3).unwrap_err();
    assert!(matches!(error, crate::Error::Io(_)));
    assert!(error.to_string().contains("injected import failure"));
    equivalent(&old, &journal.restore().unwrap());
}
