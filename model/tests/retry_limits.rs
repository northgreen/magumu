//! 策略三态、Schema 和真实 HTTP 的任意正整数/无限重试回归。
mod support;
use magumu_model::{RetryPolicy, RetryRule, retry};
use proptest::prelude::*;
use support::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(8))]

    #[test]
    fn retry_limits_preserve_json_and_schema(
        maximum in 1u64..=u64::MAX,
    ) {
        let default: RetryPolicy = serde_json::from_str("{}").unwrap();
        prop_assert_eq!(default.max_attempts, Some(1));
        for value in [serde_json::Value::Null, maximum.into()] {
            let policy: RetryPolicy = serde_json::from_value(
                serde_json::json!({"max_attempts": value}),
            ).unwrap();
            let expected = value.as_u64();
            prop_assert_eq!(policy.max_attempts, expected);
            let mut settings = provider("http://127.0.0.1".into(), false);
            settings.retry = policy.clone();
            prop_assert!(settings.validate().is_ok());
            let inherited: RetryRule = serde_json::from_value(
                serde_json::json!({"id": "inherited", "http_status": [503]}),
            ).unwrap();
            prop_assert_eq!(inherited.max_attempts, None);
            let encoded = serde_json::to_value(&inherited).unwrap();
            prop_assert!(encoded.get("max_attempts").is_none());
            let rule: RetryRule = serde_json::from_value(
                serde_json::json!({"id": "explicit", "http_status": [503],
                    "max_attempts": value}),
            ).unwrap();
            prop_assert_eq!(rule.max_attempts, Some(expected));
            let encoded = serde_json::to_value(&rule).unwrap();
            prop_assert_eq!(&encoded["max_attempts"], &value);
            let mut selected = policy.clone();
            selected.max_attempts = Some(1);
            selected.rules.push(rule);
            let compiled = retry::CompiledPolicy::new(&selected).unwrap();
            let failure = magumu_model::Failure::ModelHttp {
                status: 503, code: None, message: "busy".into(),
                retry_after_ms: None,
            };
            let decision = compiled.select(&failure, false).unwrap();
            prop_assert_eq!(decision.policy.max_attempts, expected);
            prop_assert!(retry::delay(&failure, decision.policy, u64::MAX)
                <= decision.policy.max_delay_ms);
        }
        let schema = serde_json::to_value(
            schemars::schema_for!(RetryRule),
        ).unwrap();
        let field = &schema["properties"]["max_attempts"];
        prop_assert!(field.get("default").is_none());
        prop_assert_eq!(field["minimum"].as_u64(), Some(1));
        prop_assert_eq!(field["maximum"].as_u64(), Some(u64::MAX));
        for invalid in [serde_json::json!(0), serde_json::json!(-1),
            serde_json::json!(1.5), serde_json::json!("2")] {
            let mut settings = provider("http://127.0.0.1".into(), false);
            let decoded = serde_json::from_value::<RetryPolicy>(
                serde_json::json!({"max_attempts": invalid}),
            );
            if let Ok(policy) = decoded {
                settings.retry = policy;
                prop_assert!(settings.validate().is_err());
            }
        }
    }

    #[test]
    fn http_retries_pass_ten_with_each_attempt_admitted(
        failures in 11usize..17,
        unlimited in any::<bool>(),
    ) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap().block_on(
                tokio::task::LocalSet::new().run_until(async {
                    let (endpoint, listener) = listener().await;
                    let mut settings = provider(endpoint, false);
                    settings.retry.max_attempts = if unlimited {
                        None
                    } else {
                        Some((failures + 1) as u64)
                    };
                    let mut replies: Vec<_> = (0..failures).map(|_| Reply {
                        status: 503,
                        body: serde_json::json!({"error": {
                            "message": "busy", "code": "overloaded",
                        }}).to_string(),
                        missing: 0,
                    }).collect();
                    replies.push(Reply {
                        status: 200,
                        body: chat("recovered"),
                        missing: 0,
                    });
                    let server = tokio::task::spawn_local(
                        serve(listener, replies),
                    );
                    let harness = Harness::new(settings).await;
                    let root = tempfile::tempdir().unwrap();
                    tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        harness.generate(request(
                            root.path().display().to_string(),
                        )),
                    ).await.unwrap().unwrap();
                    let received = server.await.unwrap();
                    assert_eq!(received.len(), failures + 1);
                    assert!(received.iter().all(|body| body == &received[0]));
                    assert_eq!(
                        *harness.attempts.borrow(),
                        (1..=(failures + 1) as u32).collect::<Vec<_>>(),
                    );
                    harness.close().await;
                }),
            );
    }
}

#[tokio::test]
async fn unlimited_backoff_is_cancelled_before_another_admission() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (endpoint, listener) = listener().await;
            let mut settings = provider(endpoint, false);
            settings.retry.max_attempts = None;
            settings.retry.initial_delay_ms = 30_000;
            settings.retry.max_delay_ms = 30_000;
            let harness = Harness::new(settings).await;
            let server = tokio::task::spawn_local(serve(
                listener,
                vec![Reply {
                    status: 503,
                    body: serde_json::json!({"error": {"message": "busy"}})
                        .to_string(),
                    missing: 0,
                }],
            ));
            let stopper = async {
                assert_eq!(server.await.unwrap().len(), 1);
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                harness.signal.cancel.cancel();
            };
            let root = tempfile::tempdir().unwrap();
            let (result, ()) = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                async {
                    tokio::join!(
                        harness.generate(request(
                            root.path().display().to_string()
                        )),
                        stopper,
                    )
                },
            )
            .await
            .unwrap();
            assert_eq!(
                result.unwrap_err().kind,
                magumu_agent::FailureKind::Cancelled
            );
            assert_eq!(*harness.attempts.borrow(), vec![1]);
            harness.close().await;
        })
        .await;
}

#[test]
fn unlimited_rule_overrides_finite_policy_and_authentication_hard_stops() {
    let policy: RetryPolicy = serde_json::from_value(serde_json::json!({
        "max_attempts": 1,
        "rules": [{"id": "unlimited", "http_status": [503],
            "max_attempts": null}],
    }))
    .unwrap();
    let compiled = retry::CompiledPolicy::new(&policy).unwrap();
    for status in [401, 403, 503] {
        let error = magumu_model::Failure::ModelHttp {
            status,
            code: None,
            message: "busy".into(),
            retry_after_ms: None,
        };
        let decision = compiled.select(&error, false);
        if status == 503 {
            assert_eq!(decision.unwrap().policy.max_attempts, None);
        } else {
            assert!(decision.is_none());
        }
        assert!(compiled.select(&error, true).is_none());
    }
}
