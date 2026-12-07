//! Lua消费者调用真实受管DocumentReader；无额外Application或Runtime。
use composition_compat::{Backend, ExportObject, Value, component_interface};
use composition_host::{Application, PreparedAssembly};
use magumu_document_formats::{Formats, FormatsInputs};
use magumu_document_reader::{DocumentReader, Failure, Input, Kind, Output};

struct Probe;
#[component_interface(namespace = "test", name = "document_proxy", version = 1)]
impl Probe {
    pub fn read(
        &self,
        input: Input,
    ) -> composition_compat::Result<Result<Output, Failure>> {
        let _ = input;
        unreachable!("实际对象由Lua创建")
    }
}
#[tokio::test(flavor = "current_thread")]
async fn lua_calls_fixed_owned_document_contract() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let reader =
                app.install::<Formats>(FormatsInputs {}).await.unwrap();
            let definition = composition_compat::Definition {
                name: "test.document-proxy".into(),
                backend: "lua".into(),
                inject: vec![composition_compat::Requirement::required(
                    DocumentReader::interface_id().key(),
                )],
                provide: vec![Probe::interface_id().key()],
                source: r#"
return function(ctx)
    local reader = ctx:require('documents.reader/v1')
    return ctx:object(ctx:describe('test.document_proxy/v1'), {
        read = function(args) return reader:read(args[1]) end,
    })
end
"#
                .into(),
            };
            let endpoint = composition_lua::LuaJit
                .load(&app.executor(), &definition)
                .unwrap();
            let prepared = PreparedAssembly::new(
                vec![Probe::contract()],
                vec![DocumentReader::contract().into()],
                move |owner, _| {
                    let endpoint = endpoint.clone();
                    Box::pin(async move {
                        let value = owner.invoke(endpoint, Value::Null).await?;
                        match value {
                            Value::Object(object) => Ok(vec![object]),
                            _ => Err(composition_compat::Error::ValueType(
                                "Lua object",
                            )),
                        }
                    })
                },
            )
            .unwrap();
            let instance = app.install_prepared(prepared).await.unwrap();
            let caller = app
                .scope_root(
                    "test.document-proxy.call",
                    vec![Probe::interface_id().key()],
                )
                .await
                .unwrap();
            let client = ProbeClient::new(
                caller.require(&Probe::interface_id().key()).await.unwrap(),
                caller.context(),
            )
            .unwrap();
            let body = "\n汉字λé\nliteral @path ${value}\n";
            let output = client
                .read(Input {
                    format: "rst".into(),
                    text: format!(
                        ":name: unicode\n:description: Lua原文\n{body}"
                    ),
                    kind: Kind::Skill,
                    metadata_only: false,
                })
                .await
                .unwrap()
                .unwrap();
            assert_eq!(output.body, body);
            assert_eq!(output.metadata.unwrap().description, "Lua原文");
            caller.close().await.unwrap();
            instance.retire().await.unwrap();
            reader.retire().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
