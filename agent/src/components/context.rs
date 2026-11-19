use crate::*;
use composition_compat::{Contract, Effect, InterfaceId, Method, Object, Shape, Value as Wire};
use std::collections::BTreeMap;

pub const INTERFACE: &str = "agent.context/v1";
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Projection {
    pub session: Session,
    pub builder: ContextBuilder,
    pub system: String,
    pub live: String,
    pub tools: Vec<ToolSpec>,
    pub model: String,
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Compression {
    #[serde(default)]
    pub output_limit: Option<usize>,
    pub session: Session,
    pub builder: ContextBuilder,
    pub model: String,
}
pub fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "agent".into(),
            name: "context".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([
            (
                "project".into(),
                Method {
                    arguments: vec![Shape::String],
                    output: Shape::String,
                },
            ),
            (
                "compress".into(),
                Method {
                    arguments: vec![Shape::String, Shape::Object(super::control::identity())],
                    output: Shape::String,
                },
            ),
        ]),
    }
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(format!("上下文组件调用失败：{error}"))
}
pub(crate) async fn install(application: &Application) -> Result<()> {
    if let Ok(previous) = application.interfaces().describe(INTERFACE) {
        if previous.fingerprint().map_err(bridge)? != contract().fingerprint().map_err(bridge)? {
            return Err(Error::Configuration("上下文契约不匹配".into()));
        }
        return Ok(());
    }
    let host = application.clone();
    application
        .provide(contract(), move |owner, executor| {
            let host = host.clone();
            Box::pin(async move {
                Object::export(&executor, owner, contract(), move |context, method, mut args| {
                    let host = host.clone();
                    Box::pin(async move {
                        let Wire::String(input) = args.remove(0) else {
                            unreachable!()
                        };
                        let output=if method=="project"{let input:Projection=serde_json::from_str(&input).map_err(|e|composition_compat::Error::Script(e.to_string()))?;serde_json::to_string(&project_native(&host,input).await)}else{
                            let input:Compression=serde_json::from_str(&input).map_err(|e|composition_compat::Error::Script(e.to_string()))?;let Wire::Object(control)=args.remove(0)else{unreachable!()};let cancel=tokio_util::sync::CancellationToken::new();
                            let model=super::model::client(host,&input.model);let pending=input.builder.compress_with_limit(&input.session,model,cancel.clone(),input.output_limit);tokio::pin!(pending);
                            let result=tokio::select!{result=&mut pending=>result,_=control.invoke(&context,"wait",vec![])=>{cancel.cancel();pending.await}};serde_json::to_string(&result)
                        }.map_err(|e|composition_compat::Error::Script(e.to_string()))?;
                        Ok(Effect::read(Wire::String(output)))
                    })
                })
            })
        })
        .await
        .map_err(bridge)?;
    Ok(())
}
pub(crate) async fn compress(
    application: &Application,
    input: Compression,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<Option<Summary>> {
    let scope = application
        .scope("context.compression", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let (control, guard) =
        super::control::export(&application.executor(), scope.context(), &cancel)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let Wire::String(output) = scope
            .call(
                &object,
                "compress",
                vec![
                    Wire::String(serde_json::to_string(&input)?),
                    Wire::Object(control),
                ],
            )
            .await
            .map_err(bridge)?
        else {
            return Err(Error::Protocol("压缩组件返回错误类型".into()));
        };
        serde_json::from_str::<Result<Option<Summary>>>(&output).map_err(Error::from)?
    }
    .await;
    guard.0.cancel();
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|value| cleanup.map(|_| value))
}
async fn project_native(
    application: &Application,
    input: Projection,
) -> Result<(Vec<Message>, usize)> {
    // 保留UTF-8字节保守预算；提供者计数更大时采用实际值，不能放松硬预算
    let (messages, estimate) = input.builder.build(
        &input.session,
        &input.system,
        &input.live,
        &input.tools,
        &DemoModel,
    )?;
    let measured =
        super::model::count(application, &input.model, serde_json::to_string(&messages)?)
            .await?
            .saturating_add(
                super::model::count(
                    application,
                    &input.model,
                    serde_json::to_string(&input.tools)?,
                )
                .await?,
            );
    let tokens = estimate.max(measured);
    if tokens > input.builder.budget()? {
        return Err(Error::ContextBudgetExceeded);
    }
    Ok((messages, tokens))
}
pub(crate) async fn project(
    application: &Application,
    input: Projection,
) -> Result<(Vec<Message>, usize)> {
    let scope = application
        .scope("context.projection", vec![INTERFACE.into()])
        .await
        .map_err(bridge)?;
    let result = async {
        let object = scope.require(INTERFACE).await.map_err(bridge)?;
        let Wire::String(output) = scope
            .call(
                &object,
                "project",
                vec![Wire::String(serde_json::to_string(&input)?)],
            )
            .await
            .map_err(bridge)?
        else {
            return Err(Error::Protocol("上下文组件返回错误类型".into()));
        };
        serde_json::from_str::<Result<(Vec<Message>, usize)>>(&output).map_err(Error::from)?
    }
    .await;
    let cleanup = scope.close().await.map_err(bridge);
    result.and_then(|output| cleanup.map(|_| output))
}
