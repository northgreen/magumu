//! 紧凑字段容器保持标准映射的排序、覆盖、查找和可变访问语义。
use composition_compat::{Value, ValueMap};
use std::collections::BTreeMap;

#[test]
fn collection_matches_ordered_map_including_duplicate_keys() {
    let entries = ["z", "a", "z", "c", "a", "z"];
    let fields: ValueMap = entries
        .iter()
        .enumerate()
        .map(|(i, key)| ((*key).into(), Value::Unsigned(i as u64)))
        .collect();
    let expected: BTreeMap<_, _> = entries
        .iter()
        .enumerate()
        .map(|(i, key)| ((*key).to_owned(), i as u64))
        .collect();
    assert_eq!(fields.len(), expected.len());
    for ((name, value), (expected_name, expected_value)) in
        fields.iter().zip(&expected)
    {
        assert_eq!(name, expected_name);
        assert!(matches!(value, Value::Unsigned(v) if v == expected_value));
    }
    let mut fields = fields;
    assert!(matches!(
        fields.insert("a".into(), Value::Null),
        Some(Value::Unsigned(4))
    ));
    fields["a"] = Value::Bool(true);
    assert!(matches!(fields.get_mut("a"), Some(Value::Bool(true))));
    assert!(matches!(fields.remove("a"), Some(Value::Bool(true))));
    assert!(!fields.contains_key("a"));
    assert!(fields.remove("absent").is_none());
    let restored: ValueMap = BTreeMap::from(fields).into();
    assert_eq!(
        restored.keys().map(String::as_str).collect::<Vec<_>>(),
        ["c", "z"]
    );
}

#[test]
fn value_slots_are_not_sized_by_object_capability() {
    // 每个小标量/列表元素都共用这个槽位；Object自身保持不透明共享能力。
    assert!(std::mem::size_of::<Value>() <= 8 * std::mem::size_of::<usize>());
    assert_eq!(
        std::mem::size_of::<composition_compat::Object>(),
        std::mem::size_of::<usize>()
    );
    assert!(ValueMap::new().is_empty());
    let fields = ValueMap::from([("only".into(), Value::Null)]);
    assert_eq!(fields.values().count(), 1);
    assert_eq!((&fields).into_iter().count(), 1);
    assert_eq!(fields.into_iter().count(), 1);
}
