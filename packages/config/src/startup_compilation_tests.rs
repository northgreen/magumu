//! 启动批次纯程序复用、完整指纹与资源边界属性。
use super::*;
use crate::{Definition, ErrorKind};
use proptest::prelude::*;
use serde_json::{Value, json};

static TEST_LOCK: Mutex<()> = Mutex::new(());

/// 为每次属性运行生成独立完整 Schema。
fn schema(marker: u64) -> Value {
    json!({
        "description": format!("startup-{marker}"),
        "type": "integer",
        "minimum": 0,
        "default": 1,
        "examples": [2]
    })
}

/// 经真实 Definition 边界编译，保留调用方错误身份。
fn compile_definition(id: &str, schema: Value) -> CompiledDefinition {
    Definition::new(id, schema).unwrap().compile().unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn workers_share_program_and_rebind_errors(
        marker in any::<u64>(),
        workers in 2usize..6,
        value in 0i64..1000,
    ) {
        let _serial = TEST_LOCK.lock().unwrap();
        let _scope = StartupCompilationScope::enter();
        let source = schema(marker);
        let original = compile_definition("publisher", source.clone());
        let handles: Vec<_> = (0..workers).map(|index| {
            let source = source.clone();
            std::thread::spawn(move || {
                compile_definition(&format!("reader-{index}"), source)
            })
        }).collect();
        for (index, handle) in handles.into_iter().enumerate() {
            let compiled = handle.join().unwrap();
            prop_assert!(Arc::ptr_eq(&original.program, &compiled.program));
            prop_assert!(compiled.validate(&json!(value)).is_ok());
            let error = compiled.validate(&json!(-1)).unwrap_err();
            prop_assert_eq!(error.kind, ErrorKind::InvalidValue);
            prop_assert_eq!(error.definition, format!("reader-{index}"));
            prop_assert!(compiled.validate(&json!(value)).is_ok());
        }
    }

    #[test]
    fn every_complete_schema_change_invalidates_program(marker in any::<u64>()) {
        let _serial = TEST_LOCK.lock().unwrap();
        let _scope = StartupCompilationScope::enter();
        let source = schema(marker);
        let original = compile_definition("original", source.clone());
        for (field, replacement) in [
            ("description", json!("changed description")),
            ("default", json!(3)),
            ("examples", json!([4])),
            ("type", json!("number")),
        ] {
            let mut changed = source.clone();
            changed[field] = replacement;
            let compiled = compile_definition("changed", changed);
            prop_assert_ne!(original.fingerprint(), compiled.fingerprint());
            prop_assert!(!Arc::ptr_eq(&original.program, &compiled.program));
        }
        for (field, invalid) in [
            ("description", json!("")),
            ("default", json!(-1)),
            ("examples", json!([-1])),
            ("type", json!("invalid-type")),
        ] {
            let mut changed = source.clone();
            changed[field] = invalid;
            for id in ["invalid-first", "invalid-second"] {
                let error = Definition::new(id, changed.clone())
                    .unwrap().compile().err().unwrap();
                prop_assert_eq!(error.definition, id);
            }
        }
    }

    #[test]
    fn bounded_cache_respects_count_and_bytes(
        costs in proptest::collection::vec(0usize..=MAX_SCHEMA_BYTES + 1, 1..40),
    ) {
        let _serial = TEST_LOCK.lock().unwrap();
        let program = compile_definition("budget", schema(0)).program;
        let mut cache = Cache::default();
        for cost in costs {
            let previous_len = cache.entries.len();
            let previous_bytes = cache.bytes;
            cache.insert(cost, program.clone());
            prop_assert!(cache.entries.len() <= MAX_ENTRIES);
            prop_assert!(cache.bytes <= MAX_SCHEMA_BYTES);
            prop_assert_eq!(cache.bytes,
                cache.entries.iter().map(|(bytes, _)| bytes).sum::<usize>());
            if cost > MAX_SCHEMA_BYTES {
                prop_assert_eq!(cache.entries.len(), previous_len);
                prop_assert_eq!(cache.bytes, previous_bytes);
            }
        }
        let mut cache = Cache::default();
        for _ in 0..=MAX_ENTRIES {
            cache.insert(0, program.clone());
        }
        prop_assert_eq!(cache.entries.len(), MAX_ENTRIES);
        cache.insert(MAX_SCHEMA_BYTES, program.clone());
        prop_assert_eq!(cache.bytes, MAX_SCHEMA_BYTES);
        cache.insert(1, program);
        prop_assert_eq!(cache.bytes, 1);
        prop_assert_eq!(cache.entries.len(), 1);
    }

    #[test]
    fn final_guard_releases_batch_and_live_results_survive(marker in any::<u64>()) {
        let _serial = TEST_LOCK.lock().unwrap();
        let outer = StartupCompilationScope::enter();
        let nested = StartupCompilationScope::enter();
        let source = schema(marker);
        let original = compile_definition("original", source.clone());
        let weak = Arc::downgrade(&original.program);
        drop(outer);
        let second = std::thread::spawn({
            let source = source.clone();
            move || compile_definition("second", source)
        }).join().unwrap();
        prop_assert!(Arc::ptr_eq(&original.program, &second.program));
        drop(nested);
        prop_assert!(original.validate(&json!(1)).is_ok());
        let next = StartupCompilationScope::enter();
        let fresh = compile_definition("fresh", source);
        prop_assert!(!Arc::ptr_eq(&original.program, &fresh.program));
        drop(original);
        drop(second);
        prop_assert!(weak.upgrade().is_none());
        let fresh_weak = Arc::downgrade(&fresh.program);
        drop(fresh);
        prop_assert!(fresh_weak.upgrade().is_some());
        drop(next);
        prop_assert!(fresh_weak.upgrade().is_none());
    }
}
