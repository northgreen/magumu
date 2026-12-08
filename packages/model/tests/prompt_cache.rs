mod support;
use magumu_model::AuditLink;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};
use support::{Harness, Reply, listener, provider, request, serve};

#[tokio::test]
async fn cache_wire_parameters_and_session_identity() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for responses in [false, true] {
                let (endpoint, listener) = listener().await;
                let mut provider = provider(endpoint, responses);
                provider.models[0].model = "actual-model".into();
                provider.options = json!({"prompt_cache": if responses {
                    json!({"capability":"responses","responses":{"ttl":"12h"}})
                } else {
                    json!({"capability":"retention_24h","retention":"long"})
                }});
                let terminal = if responses {
                    format!(
                        "data: {}\n\n",
                        json!({
                            "type": "response.completed",
                            "response": {
                                "status": "completed",
                                "output": [],
                                "usage": {
                                    "input_tokens": 10,
                                    "output_tokens": 1,
                                    "input_tokens_details": {
                                        "cached_tokens": 3
                                    }
                                }
                            }
                        })
                    )
                } else {
                    support::chat("ok")
                };
                let server = tokio::task::spawn_local(serve(
                    listener,
                    (0..3)
                        .map(|_| Reply {
                            status: 200,
                            body: terminal.clone(),
                            missing: 0,
                        })
                        .collect(),
                ));
                let link = Rc::new(RefCell::new(AuditLink {
                    project: Some("hashed-project".into()),
                    session: Some(17),
                    agent: Some(21),
                    run: Some(1),
                    ..Default::default()
                }));
                let harness =
                    Harness::linked(provider, None, link.clone()).await;
                for index in 0..3 {
                    link.borrow_mut().run = Some(index + 1);
                    if index == 2 {
                        link.borrow_mut().agent = Some(22);
                    }
                    let mut input = request(format!("request-{index}"));
                    // 旧调用方缓存字段不能覆盖中立会话身份。
                    input.cache_key = Some(format!("run-dependent-{index}"));
                    harness.generate(input).await.unwrap();
                }
                let bodies = server.await.unwrap();
                let first = bodies[0]["prompt_cache_key"].as_str().unwrap();
                assert_eq!(first.len(), 64);
                assert_eq!(
                    bodies[0]["prompt_cache_key"],
                    bodies[1]["prompt_cache_key"]
                );
                assert_ne!(
                    bodies[0]["prompt_cache_key"],
                    bodies[2]["prompt_cache_key"]
                );
                for body in bodies {
                    assert_eq!(body["model"], "actual-model");
                    if responses {
                        assert_eq!(
                            body["prompt_cache_options"],
                            json!({"mode":"implicit","ttl":"12h"})
                        );
                        assert!(body.get("prompt_cache_retention").is_none());
                        assert!(body.get("stream_options").is_none());
                    } else {
                        assert_eq!(body["prompt_cache_retention"], "24h");
                        assert!(body.get("prompt_cache_options").is_none());
                    }
                }
                harness.close().await;
            }
        })
        .await;
}
