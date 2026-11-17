//! 默认四Tab装配只初始化一次，不随依赖重新激活覆盖用户布局
use composition_compat::{Contract, Effect, GuestContext, InterfaceId, Method, Object, Shape};
use next_agent::{Application, Error, Result};
use std::collections::BTreeMap;
fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "ui".into(),
            name: "workspace".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "select".into(),
            Method {
                arguments: vec![Shape::Integer {
                    signed: false,
                    bits: 8,
                }],
                output: Shape::Null,
            },
        )]),
    }
}
pub(super) async fn install(application: &Application, root: &GuestContext) -> Result<()> {
    application
        .provide_in(
            root,
            contract(),
            vec![super::control::INTERFACE.into()],
            move |owner, executor| {
                Box::pin(async move {
                    let control = owner.require_object(super::control::INTERFACE).await?;
                    control.invoke(&owner, "initialize", vec![]).await?;
                    Object::export(&executor, owner, contract(), move |context, _, args| {
                        let control = control.clone();
                        Box::pin(async move {
                            Ok(Effect::read(
                                control.invoke(&context, "select", args).await?,
                            ))
                        })
                    })
                })
            },
        )
        .await
        .map_err(|error| Error::Protocol(format!("默认工作区装配失败：{error}")))?;
    Ok(())
}
