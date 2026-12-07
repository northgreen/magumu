use magumu_run_controller::*;
use serde_json::json;
struct Echo;
struct Wrong;
impl Tool for Wrong {
    fn execute(
        &self,
        _: ToolContext,
        _: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        Box::pin(async { Ok(json!("not an object")) })
    }
}
impl Tool for Echo {
    fn execute(
        &self,
        _: ToolContext,
        args: serde_json::Value,
    ) -> LocalFuture<Result<serde_json::Value>> {
        Box::pin(async move { Ok(args) })
    }
}
fn spec(input: serde_json::Value) -> ToolSpec {
    ToolSpec {
        default_policy: None,
        name: "schema.test".into(),
        description: "test".into(),
        input,
        output: json!({"type":"object"}),
        generation: 0,
        permission: Permission::Read,
        parallel: true,
    }
}
#[test]
fn invalid_schema_constraints_are_rejected_at_registration() {
    for schema in [
        json!({"type":"string","pattern":"x"}),
        json!({"type":"number","minimum":10,"maximum":1}),
        json!({"type":"array","items":{"type":"string","minLength":-1}}),
        json!({"type":"string","items":{"type":"string"}}),
        json!({"type":"object","properties":{"x":{"type":"string"}},"required":["y"]}),
        json!({"type":"string","enum":["a","a"]}),
        json!({"type":"integer","enum":["no"]}),
        json!({"type":"object","additionalProperties":{}}),
    ] {
        assert!(
            matches!(
                Tools::default().register(spec(schema.clone()), Echo),
                Err(Error::Configuration(_))
            ),
            "accepted {schema}"
        );
    }
}
#[tokio::test]
async fn arguments_and_output_are_both_checked() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let tools = Tools::default();
        let _registration = tools
            .register(
                spec(json!({
                    "type": "object",
                    "properties": {
                        "n": {"type": "integer", "minimum": 1, "maximum": 3},
                        "name": {
                            "type": "string",
                            "minLength": 1,
                            "maxLength": 2
                        },
                        "items": {
                            "type": "array",
                            "items": {"type": "boolean"},
                            "minItems": 1,
                            "maxItems": 2
                        }
                    },
                    "required": ["n", "name", "items"],
                    "additionalProperties": false
                })),
                Echo,
            )
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        for args in [
            json!({}),
            json!({"n":4,"name":"a","items":[true]}),
            json!({"n":2,"name":"long","items":[true]}),
            json!({"n":2,"name":"a","items":[]}),
            json!({"n":2,"name":"a","items":[1]}),
            json!({"n":2,"name":"a","items":[true],"extra":1}),
        ] {
            let (tx, _) = tokio::sync::mpsc::channel(1);
            assert!(matches!(
                tools
                    .execute(
                        &tools.snapshot()[0],
                        ToolContext {
                            subject: ExecutionSubject::Task(1),
                            agent: 1,
                            task: 1,
                            run: 1,
                            workspace: dir.path().into(),
                            cancel: tokio_util::sync::CancellationToken::new(),
                            progress: tx
                        },
                        args
                    )
                    .await,
                Err(Error::InvalidArguments(_))
            ));
        }
        let other = Tools::default();
        let _wrong = other
            .register(spec(json!({"type":"object"})), Wrong)
            .unwrap();
        let (tx, _) = tokio::sync::mpsc::channel(1);
        assert!(matches!(
            other
                .execute(
                    &other.snapshot()[0],
                    ToolContext {
                        subject: ExecutionSubject::Task(1),
                        agent: 1,
                        task: 1,
                        run: 1,
                        workspace: dir.path().into(),
                        cancel: tokio_util::sync::CancellationToken::new(),
                        progress: tx
                    },
                    json!({})
                )
                .await,
            Err(Error::InvalidOutput(_))
        ));
    }
}
