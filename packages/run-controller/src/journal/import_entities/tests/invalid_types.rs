//! 完整坏行逐事务拒绝，后续有效行保持未消费。
use super::*;

#[test]
fn bad_complete_entity_types_roll_back_before_next_valid_record() {
    let directory = tempfile::tempdir().unwrap();
    let old = fixture("已确认原文", 1);
    let next = fixture("后续有效根", 3);
    for field in ["notices", "run_state", "recovery_revision"] {
        let path = directory.path().join(format!("{field}.sqlite"));
        let (mut journal, _) = EntityJournal::open(&path).unwrap();
        let mut bad = serde_json::to_value(fixture("坏行", 2)).unwrap();
        match field {
            "notices" => bad["notices"] = serde_json::json!([123]),
            "run_state" => bad["runs"]["11"]["state"] = 123.into(),
            "recovery_revision" => {
                bad["sessions"]["7"]["recovery"]["revision"] = "bad".into();
            }
            _ => unreachable!(),
        }
        let mut bytes = encoded(&old);
        bytes.extend_from_slice(&serde_json::to_vec(&bad).unwrap());
        bytes.push(b'\n');
        let bad_end = bytes.len() as u64;
        bytes.extend_from_slice(&encoded(&next));
        let original = bytes.clone();
        let mut reader = Cursor::new(bytes);
        assert!(
            journal
                .import_record(|sink| import_record(&mut reader, sink))
                .unwrap()
        );
        equivalent(&old, &journal.restore().unwrap());
        let error = journal
            .import_record(|sink| import_record(&mut reader, sink))
            .unwrap_err();
        assert!(matches!(error, crate::Error::Io(_)), "{field}");
        assert_eq!(reader.position(), bad_end, "{field}");
        equivalent(&old, &journal.restore().unwrap());
        assert_eq!(reader.get_ref(), &original, "{field}");
        // 只有调用方明确继续时才解析下一条，坏行已返回错误。
        assert!(
            journal
                .import_record(|sink| import_record(&mut reader, sink))
                .unwrap()
        );
        equivalent(&next, &journal.restore().unwrap());
    }
}
