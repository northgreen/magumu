//! 输入路由只做映射和转交，所有界面写入由Desktop控制接口执行
use super::desktop::InputAction;
use crate::Bindings;
use composition_compat::{Effect, GuestContext, Object, Value as Wire};
use next_agent::{Application, Error, Result};
pub(super) async fn install(
    application: &Application,
    root: &GuestContext,
    bindings: Bindings,
) -> Result<()> {
    application
        .provide_in(
            root,
            super::desktop::input_contract(),
            vec![super::control::INTERFACE.into()],
            move |owner, executor| {
                let bindings = bindings.clone();
                Box::pin(async move {
                    let control = owner.require_object(super::control::INTERFACE).await?;
                    Object::export(
                        &executor,
                        owner,
                        super::desktop::input_contract(),
                        move |caller, _, mut args| {
                            let bindings = bindings.clone();
                            let control = control.clone();
                            Box::pin(async move {
                                let Wire::String(input) = args.remove(0) else {
                                    unreachable!()
                                };
                                let mut action: InputAction = serde_json::from_str(&input)
                                    .map_err(|error| {
                                        composition_compat::Error::InvalidOperation(
                                            error.to_string(),
                                        )
                                    })?;
                                if let InputAction::Key(key) = &mut action {
                                    *key = bindings.map(*key);
                                }
                                let input = serde_json::to_string(&action).map_err(|error| {
                                    composition_compat::Error::InvalidOperation(error.to_string())
                                })?;
                                Ok(Effect::read(
                                    control
                                        .invoke(&caller, "dispatch", vec![Wire::String(input)])
                                        .await?,
                                ))
                            })
                        },
                    )
                })
            },
        )
        .await
        .map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(())
}
