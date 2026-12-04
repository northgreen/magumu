use magumu_model::{Failure, RetryPolicy, retry};

#[test]
fn discovery_policy_uses_first_matching_rule_and_its_attempt_limit() {
    let policy: RetryPolicy = serde_json::from_value(serde_json::json!({
        "max_attempts": 1,
        "initial_delay_ms": 10,
        "max_delay_ms": 100,
        "statuses": [503],
        "rules": [
            {"id":"busy", "http_status":[409], "code":["busy"],
             "message_regex":"try again", "max_attempts":3},
            {"id":"stop", "http_status":[409], "max_attempts":1}
        ]
    }))
    .unwrap();
    let compiled = retry::CompiledPolicy::new(&policy).unwrap();
    let error = Failure::ModelHttp {
        status: 409,
        code: Some("busy".into()),
        message: "try again".into(),
        retry_after_ms: Some(0),
    };
    let decision = compiled.select(&error, false).unwrap();
    assert_eq!(decision.rule_id, Some("busy"));
    assert_eq!(decision.policy.max_attempts, Some(3));
    assert_eq!(retry::delay(&error, decision.policy, 1), 0);
    assert!(compiled.select(&error, true).is_none());
    let no_message_match = Failure::ModelHttp {
        status: 409,
        code: Some("busy".into()),
        message: "other".into(),
        retry_after_ms: None,
    };
    let decision = compiled.select(&no_message_match, false).unwrap();
    assert_eq!(decision.rule_id, Some("stop"));
    assert_eq!(decision.policy.max_attempts, Some(1));
    assert!(
        compiled
            .select(&Failure::NetworkAuditAfterSend, false)
            .is_none()
    );
}
