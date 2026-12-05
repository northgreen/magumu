//! 协议回归：开放 Data、类型化 map 键及无损平台路径保留可检查身份和错误
use super::*;
use composition_compat::{Shape, Value};

#[test]
fn portable_tool_execution_uses_mapped_wire_fields() {
    fn proven<T: PortableValue>() {}
    proven::<ToolExecution>();
    proven::<<serde_json::Value as ProtocolField>::Wire>();
    proven::<<Option<serde_json::Value> as ProtocolField>::Wire>();
    proven::<<Option<ApprovalSource> as ProtocolField>::Wire>();
    proven::<<Option<Error> as ProtocolField>::Wire>();

    let original = ToolExecution {
        tool_session: Some("session".into()),
        tool_generation: 7,
        approval: Some(ApprovalSource::Rule {
            scope: ApprovalScope::Agent(9),
            id: 3,
        }),
        id: "call".into(),
        run: 4,
        agent: 9,
        name: "test".into(),
        arguments: serde_json::json!({"limit": u64::MAX, "null": null}),
        state: "failed".into(),
        output: Some(serde_json::json!([true, {"text": "data"}])),
        error: Some(Error::Knowledge(magumu_knowledge::Error::Timeout {
            operation: "checker".into(),
            millis: 42,
        })),
        progress: "done".into(),
        started_ms: 11,
        finished_ms: Some(12),
    };
    let value = original.clone().into_value().unwrap();
    let Value::Record { type_name, fields } = &value else {
        panic!("tool execution must keep its nominal record")
    };
    assert_eq!(type_name, "agent.tool_execution/v2");
    assert!(matches!(fields["arguments"], Value::Map(_)));
    assert_eq!(ToolExecution::from_value(value).unwrap(), original);
}

#[test]
fn structured_errors_preserve_every_inspectable_field() {
    let errors = [
        Error::Conflict {
            expected: 7,
            actual: 9,
        },
        Error::ModelTimeout {
            phase: ModelTimeoutPhase::ResponseBody,
            timeout_ms: 42,
        },
        Error::ModelHttp {
            code: Some("busy".into()),
            status: 429,
            message: "bounded".into(),
            retry_after_ms: Some(83),
        },
        Error::CommandFailed {
            code: Some(3),
            stdout: "out".into(),
            stderr: "err".into(),
            truncated: true,
        },
        Error::PartialEffects("already written".into()),
        Error::FileAccess {
            path: "a".into(),
            reason: FileFailure::OutsideWorkspace,
        },
        Error::SourceChanged {
            expected: "before".into(),
            actual: "after".into(),
        },
    ];
    for error in errors {
        let value = error.clone().into_value().unwrap();
        assert!(matches!(value, Value::Variant { .. }));
        assert_eq!(Error::from_value(value).unwrap(), error);
    }
}

#[test]
fn retry_rules_keep_structured_codes_and_reject_previous_nominal_errors() {
    let policy: RetryPolicy = serde_json::from_value(serde_json::json!({
        "rules": [{
            "id": "busy",
            "http_status": [409],
            "code": ["overloaded"],
            "message_regex": "later",
            "max_attempts": 2
        }]
    }))
    .unwrap();
    let value = policy.clone().into_value().unwrap();
    assert_eq!(
        serde_json::to_value(RetryPolicy::from_value(value).unwrap()).unwrap(),
        serde_json::to_value(policy).unwrap()
    );
    let mut value = Error::ModelHttp {
        status: 429,
        code: Some("overloaded".into()),
        message: "bounded".into(),
        retry_after_ms: Some(5),
    }
    .into_value()
    .unwrap();
    let Value::Variant { type_name, .. } = &mut value else {
        panic!("错误须使用名义Variant");
    };
    assert_eq!(type_name, "agent.error/v9");
    *type_name = "agent.error/v3".into();
    assert!(Error::from_value(value).is_err());
}

#[test]
fn nullable_retry_limits_use_new_nominal_wire_versions() {
    for (policy_limit, rule_limit) in [
        (None, None),
        (Some(u64::MAX), Some(None)),
        (Some(1), Some(Some(u64::MAX))),
    ] {
        let mut policy = RetryPolicy {
            max_attempts: policy_limit,
            ..RetryPolicy::default()
        };
        let mut rule: RetryRule = serde_json::from_value(serde_json::json!({
            "id": "override", "code": ["busy"]
        }))
        .unwrap();
        rule.max_attempts = rule_limit;
        policy.rules.push(rule.clone());
        let mut wire = policy.clone().into_value().unwrap();
        let restored = RetryPolicy::from_value(wire.clone()).unwrap();
        assert_eq!(restored.max_attempts, policy_limit);
        assert_eq!(restored.rules[0].max_attempts, rule_limit);
        let Value::Record { type_name, .. } = &mut wire else {
            panic!("重试策略须为名义Record");
        };
        assert_eq!(type_name, "agent.retry_policy/v4");
        *type_name = "agent.retry_policy/v3".into();
        assert!(RetryPolicy::from_value(wire).is_err());

        let mut wire = rule.into_value().unwrap();
        let Value::Record { type_name, .. } = &mut wire else {
            panic!("重试规则须为名义Record");
        };
        assert_eq!(type_name, "agent.retry_rule/v2");
        *type_name = "agent.retry_rule/v1".into();
        assert!(RetryRule::from_value(wire).is_err());
    }
}

#[test]
fn snapshot_keeps_typed_id_keys_and_rejects_duplicates() {
    let mut snapshot = Snapshot::default();
    snapshot
        .approval
        .agents
        .insert(u64::MAX, ApprovalSettings::default());
    let value = snapshot.into_value().unwrap();
    let restored = Snapshot::from_value(value).unwrap();
    assert!(restored.approval.agents.contains_key(&u64::MAX));
    type Map = BTreeMap<Id, ApprovalSettings>;
    let entries = vec![
        (1, ApprovalSettings::default()),
        (1, ApprovalSettings::default()),
    ];
    let wire = entries;
    assert!(<Map as ProtocolField>::from_wire(wire).is_err());
}

#[test]
fn open_fields_are_data_not_json_strings_or_capabilities() {
    let call = ToolCall {
        id: "call".into(),
        name: "test".into(),
        arguments: serde_json::json!({"max": u64::MAX, "empty": [], "null": null}),
    };
    let value = call.clone().into_value().unwrap();
    let Value::Record { fields, .. } = &value else {
        panic!("record required")
    };
    assert!(matches!(fields["arguments"], Value::Map(_)));
    assert_eq!(ToolCall::from_value(value).unwrap(), call);
    let mut forged = call.into_value().unwrap();
    let Value::Record { fields, .. } = &mut forged else {
        unreachable!()
    };
    fields.insert(
        "arguments".into(),
        Value::Record {
            type_name: "forged.capability/v1".into(),
            fields: composition_compat::ValueMap::new(),
        },
    );
    assert!(ToolCall::from_value(forged).is_err());
    let mut types = BTreeMap::new();
    assert!(!matches!(Snapshot::shape(&mut types), Shape::String));
    assert!(types.contains_key("agent.snapshot/v6"));
}

#[cfg(unix)]
#[test]
fn unix_path_roundtrip_is_lossless_and_windows_is_rejected() {
    use std::os::unix::ffi::OsStringExt;
    let path = PathBuf::from(std::ffi::OsString::from_vec(vec![b'/', 0xff]));
    let wire = PathValue::from(path.clone()).into_value().unwrap();
    assert_eq!(
        PathBuf::try_from(PathValue::from_value(wire).unwrap()).unwrap(),
        path
    );
    assert!(
        PathBuf::try_from(PathValue::Windows {
            units: vec![0xd800]
        })
        .is_err()
    );
}

/// 此项在 Linux 上只证明 wire UTF-16 载荷无损，不代表 Windows OsString。
#[test]
fn windows_wire_preserves_every_utf16_unit_including_surrogates() {
    for unit in 0..=u16::MAX {
        let path = PathValue::Windows { units: vec![unit] };
        let value = path.clone().into_value().unwrap();
        assert_eq!(PathValue::from_value(value).unwrap(), path);
    }
}

#[cfg(unix)]
#[test]
fn unix_os_string_preserves_all_bytes_and_rejects_foreign_payloads() {
    use std::os::unix::ffi::OsStringExt;
    let cases = [
        vec![],
        (0..=u8::MAX).collect(),
        b"/tmp/../a\\b\0".to_vec(),
        vec![0xc0, 0x80, 0xed, 0xa0, 0x80, 0xff],
    ];
    for bytes in cases {
        let original =
            PathBuf::from(std::ffi::OsString::from_vec(bytes.clone()));
        let wire = PathValue::from(original).into_value().unwrap();
        let restored =
            PathBuf::try_from(PathValue::from_value(wire).unwrap()).unwrap();
        assert_eq!(restored.into_os_string().into_vec(), bytes);
    }
    for units in [
        vec![],
        vec![0],
        vec![0xd800],
        vec![0xdc00],
        vec![0xd800, 0xdc00],
    ] {
        assert!(matches!(
            PathBuf::try_from(PathValue::Windows { units }),
            Err(composition_compat::Error::ValueType(_))
        ));
    }
}

/// 只在真正 Windows 上执行：OsString::from_wide/encode_wide 的无损属性。
#[cfg(windows)]
#[test]
fn windows_os_string_roundtrip_preserves_utf16_properties() {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    fn roundtrip(units: Vec<u16>) {
        let path = PathBuf::from(std::ffi::OsString::from_wide(&units));
        let wire = PathValue::from(path).into_value().unwrap();
        let restored =
            PathBuf::try_from(PathValue::from_value(wire).unwrap()).unwrap();
        assert_eq!(
            restored.as_os_str().encode_wide().collect::<Vec<_>>(),
            units
        );
    }
    // 穷举全部单码元，覆盖独立高/低代理项，且不依赖随机样本命中。
    for unit in 0..=u16::MAX {
        roundtrip(vec![unit]);
    }
    roundtrip((0..=u16::MAX).collect());
    for units in [
        vec![],
        vec![0, 0xd800, 0, 0xdc00],
        vec![0xd800, 0xdc00, 0xdbff, 0xdfff],
        vec![0xdc00, 0xd800, 0xd800],
        "C:\\目录\\..\\file".encode_utf16().collect(),
    ] {
        roundtrip(units);
    }
    assert!(matches!(
        PathBuf::try_from(PathValue::Unix {
            bytes: composition_compat::Bytes(vec![b'/', 0xff]),
        }),
        Err(composition_compat::Error::ValueType(_))
    ));
}
