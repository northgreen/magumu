//! 获授Buffer的局部键位发布边界；先合并校验，再同步替换目录和编译快照
use magumu_orchestration::{Error, Result};
/// 只在明确授予的Buffer句柄上注册；全局和desktop Hydra不对插件开放
pub(super) fn bind(
    state: &mut crate::Ui,
    key: &str,
    mut config: crate::keymap::Config,
    owner: composition_core::BindingId,
) -> Result<()> {
    config.tag(&format!("component:{:?}", owner));
    if !config.global.is_empty()
        || config.scroll.is_some()
        || config.buffers.len() != 1
        || config.buffers[0].buffer != key
        || config
            .hydras
            .values()
            .any(|hydra| hydra.scope != "buffer_view")
    {
        return Err(Error::Configuration(
            "Buffer绑定仅允许当前Buffer规则与buffer_view Hydra".into(),
        ));
    }
    let prefix = format!("buffer.{key}.");
    if config
        .modes
        .keys()
        .chain(config.hydras.keys())
        .any(|name| !name.starts_with(&prefix))
    {
        return Err(Error::Configuration(format!(
            "局部Mode/Hydra必须使用{prefix}命名空间"
        )));
    }
    if config.modes.values().any(|mode| {
        mode.extends
            .iter()
            .any(|parent| !parent.starts_with(&prefix))
    }) || config.buffers[0]
        .mode
        .as_ref()
        .is_some_and(|mode| !mode.starts_with(&prefix))
        || config.buffers[0]
            .minor_modes
            .iter()
            .any(|mode| !mode.starts_with(&prefix))
    {
        return Err(Error::Configuration(
            "局部Mode不能借用未授予的模式定义".into(),
        ));
    }
    config.validate()?;
    for binding in config
        .buffers
        .iter()
        .flat_map(|rule| &rule.bindings)
        .chain(config.modes.values().flat_map(|mode| &mode.bindings))
        .chain(config.hydras.values().flat_map(|hydra| &hydra.heads))
    {
        if let Some(action) = &binding.action {
            let own = state
                .action_directory
                .entries
                .owned(action, owner)
                .is_some_and(|entry| {
                    entry.owner.identity() == owner
                        && entry.descriptor.version == binding.version
                });
            if !own
                && !matches!(
                    action.as_str(),
                    "ui.scroll"
                        | "ui.scroll.page_up"
                        | "ui.scroll.page_down"
                        | "ui.select.up"
                        | "ui.select.down"
                        | "edit.insert"
                        | "edit.left"
                        | "edit.right"
                )
            {
                return Err(Error::Configuration(
                    "局部绑定未获授动作能力".into(),
                ));
            }
        }
    }
    let mut candidate = state.keymap_directory.borrow().clone();
    candidate.local.insert(key.into(), (owner, config));
    state.keymaps = candidate.compile(&state.commands)?;
    *state.keymap_directory.borrow_mut() = candidate;
    state.action_generation = u64::MAX;
    state.sync_actions();
    Ok(())
}
