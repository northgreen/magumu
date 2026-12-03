//! 官方默认展示器仍绑定宿主签发的精确工具代次；显式扩展注册优先。
use super::*;
use std::collections::BTreeMap;
type Key = (String, u64);
#[derive(Default)]
pub(super) struct State {
    pub entries: BTreeMap<Key, (composition_host::Scope, Entry)>,
    pub revision: u64,
    provider: Option<composition_core::BindingId>,
}

pub(super) async fn ensure(
    app: &Application,
    root: &GuestContext,
    directory: &Directory,
    specs: &[magumu_orchestration::ToolSpec],
) -> Result<()> {
    let provider =
        app.provider("ui.tool_presenter/v2").await.map_err(bridge)?;
    let previous = directory.official.borrow().provider;
    let keys: Vec<_> = directory
        .official
        .borrow()
        .entries
        .keys()
        .cloned()
        .collect();
    for key in keys {
        if previous == provider
            && specs
                .iter()
                .any(|spec| spec.name == key.0 && spec.generation == key.1)
        {
            continue;
        }
        let removed = directory.official.borrow_mut().entries.remove(&key);
        if let Some((scope, _)) = removed {
            scope.close().await.map_err(bridge)?;
        }
        let mut state = directory.official.borrow_mut();
        state.revision = state.revision.wrapping_add(1);
    }
    directory.official.borrow_mut().provider = provider;
    if provider.is_none() {
        return Ok(());
    }
    for spec in specs.iter().take(256) {
        let key = (spec.name.clone(), spec.generation);
        if directory.official.borrow().entries.contains_key(&key) {
            continue;
        }
        let entry = bind(app, root, spec).await?;
        let mut state = directory.official.borrow_mut();
        state.entries.insert(key, entry);
        state.revision = state.revision.wrapping_add(1);
    }
    Ok(())
}

async fn bind(
    app: &Application,
    root: &GuestContext,
    spec: &magumu_orchestration::ToolSpec,
) -> Result<(composition_host::Scope, Entry)> {
    let binding = bindings::interface(spec);
    let scope = app
        .scope_in(
            root,
            "ui.official.presenter",
            vec![binding.clone(), "ui.tool_presenter/v2".into()],
        )
        .await
        .map_err(bridge)?;
    let result = async {
        let tool_binding = scope.require(&binding).await.map_err(bridge)?;
        let owner = app
            .provider(&binding)
            .await
            .map_err(bridge)?
            .ok_or_else(|| Error::ToolUnavailable(spec.name.clone()))?;
        if !tool_binding.originates_from(&app.runtime(), owner)
            || tool_binding.fingerprint()
                != bindings::contract(spec).fingerprint().map_err(bridge)?
        {
            return Err(Error::Protocol(
                "官方展示器的工具绑定来源或指纹错误".into(),
            ));
        }
        let tool = app
            .provider(
                &magumu_orchestration::components::tool::contract(spec)
                    .interface
                    .key(),
            )
            .await
            .map_err(bridge)?
            .ok_or_else(|| Error::ToolUnavailable(spec.name.clone()))?;
        let handler = scope
            .require("ui.tool_presenter/v2")
            .await
            .map_err(bridge)?;
        Ok(Entry {
            owner: scope.context().core_owner(),
            tool,
            handler,
        })
    }
    .await;
    match result {
        Ok(entry) => Ok((scope, entry)),
        Err(error) => {
            scope.close().await.map_err(bridge)?;
            Err(error)
        }
    }
}
