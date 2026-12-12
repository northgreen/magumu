//! 逐字段省略并与现行 serde 声明比较，验证事务回滚。
use super::*;

fn check_omissions(path: &[&str]) {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&directory.path().join("required.sqlite")).unwrap();
    let old = fixture("保留旧根", 7);
    let candidate = fixture("候选新根", 8);
    let original = serde_json::to_value(&candidate).unwrap();
    let mut object = &original;
    for segment in path {
        object = &object[*segment];
    }
    let fields: Vec<String> =
        object.as_object().unwrap().keys().cloned().collect();
    for field in fields {
        assert!(import(&mut journal, &encoded(&old), 3).unwrap());
        let mut value = original.clone();
        let mut object = &mut value;
        for segment in path {
            object = &mut object[*segment];
        }
        object.as_object_mut().unwrap().remove(&field);
        let expected = serde_json::from_value::<crate::Snapshot>(value.clone());
        let mut bytes = serde_json::to_vec(&value).unwrap();
        bytes.push(b'\n');
        let actual = import(&mut journal, &bytes, 5);
        match expected {
            Ok(expected) => {
                assert!(actual.unwrap(), "default field {path:?}.{field}");
                equivalent(&expected, &journal.restore().unwrap());
            }
            Err(_) => {
                assert!(actual.is_err(), "required field {path:?}.{field}");
                equivalent(&old, &journal.restore().unwrap());
            }
        }
    }
}

#[test]
fn missing_required_snapshot_fields_roll_back_old_root() {
    check_omissions(&[]);
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&directory.path().join("head_only.sqlite"))
            .unwrap();
    let old = fixture("保留", 1);
    assert!(import(&mut journal, &encoded(&old), 3).unwrap());
    assert!(
        import(&mut journal, b"{\"sequence\":2,\"next_id\":100}\n", 1).is_err()
    );
    equivalent(&old, &journal.restore().unwrap());
}

#[test]
fn missing_required_session_fields_roll_back_old_root() {
    check_omissions(&["sessions", "7"]);
}

#[test]
fn missing_required_run_fields_roll_back_old_root() {
    check_omissions(&["runs", "11"]);
}

#[test]
fn recovery_and_materialized_omissions_match_serde() {
    check_omissions(&["sessions", "7", "recovery"]);
    check_omissions(&["sessions", "7", "recovery", "materialized"]);
}

#[test]
fn omitted_serde_default_fields_still_import() {
    let directory = tempfile::tempdir().unwrap();
    let (mut journal, _) =
        EntityJournal::open(&directory.path().join("default_fields.sqlite"))
            .unwrap();
    let mut value = serde_json::to_value(fixture("内容", 9)).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .retain(|field, _| routes::ROOT[4..].contains(&field.as_str()));
    for session in value["sessions"].as_object_mut().unwrap().values_mut() {
        session.as_object_mut().unwrap().remove("recovery");
    }
    for run in value["runs"].as_object_mut().unwrap().values_mut() {
        for field in ["error", "input_tokens", "output_tokens", "requests"] {
            run.as_object_mut().unwrap().remove(field);
        }
    }
    let expected =
        serde_json::from_value::<crate::Snapshot>(value.clone()).unwrap();
    let mut bytes = serde_json::to_vec(&value).unwrap();
    bytes.push(b'\n');
    assert!(import(&mut journal, &bytes, 1).unwrap());
    equivalent(&expected, &journal.restore().unwrap());
}
