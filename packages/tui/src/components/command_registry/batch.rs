//! 一次core调用内验证、发布和撤回同owner命令批次。
use super::*;
use std::collections::{BTreeSet, HashSet};

#[derive(ComponentValue)]
#[component_value(name = "ui.command.registration", version = 1)]
/// 受限批次中的一项；handler及可选补全器与命令一起登记。
pub struct Registration {
    /// 完整命令描述，generation由目录分配。
    pub spec: SlashCommand,
    /// 经core调用的固定契约处理器。
    pub callback: ObjectRef<CommandHandler>,
    /// 命令自有参数补全器。
    pub completer: Option<ObjectRef<ArgumentCompleter>>,
}

impl Registry {
    pub(super) async fn register_batch(
        self: Rc<Self>,
        caller: GuestContext,
        registrations: Vec<Registration>,
        trusted: bool,
        require_handler_owner: bool,
    ) -> composition_compat::Result<Effect> {
        if registrations.is_empty() {
            return Ok(Effect::read(Wire::Null));
        }
        if registrations.len() > 256 {
            return Err(foreign("命令目录最多256项"));
        }
        let handler_fingerprint = handler_contract().fingerprint()?;
        let completer_fingerprint =
            ArgumentCompleter::contract().fingerprint()?;
        let mut names = BTreeSet::new();
        let mut shortcuts = HashSet::new();
        for registration in &registrations {
            validate_registration(registration, trusted)?;
            let Registration {
                spec,
                callback,
                completer,
            } = registration;
            if !names.insert(spec.name.clone()) {
                return Err(foreign("命令名已注册"));
            }
            if callback.object.fingerprint() != handler_fingerprint {
                return Err(composition_compat::Error::ContractMismatch(
                    "ui.command_handler/v2".into(),
                ));
            }
            if require_handler_owner
                && !callback
                    .object
                    .originates_from(&self.runtime, caller.identity())
            {
                return Err(foreign("命令处理器owner无效"));
            }
            if let Some(completer) = completer
                && (completer.object.fingerprint() != completer_fingerprint
                    || !completer
                        .object
                        .originates_from(&self.runtime, caller.identity()))
            {
                return Err(foreign("参数提供者契约或owner无效"));
            }
            if let Some(shortcut) = &spec.shortcut {
                let key = parse_key(shortcut).map_err(foreign)?;
                if !shortcuts.insert((key.code, key.modifiers)) {
                    return Err(foreign("扩展快捷键重复"));
                }
            }
            let previous = self.entries.borrow().get(&spec.name).cloned();
            if let Some(previous) = previous
                && previous.owner.pin_live().await.is_ok()
                && !self.entries.can_replace(&spec.name, &caller)
            {
                return Err(foreign("命令名已注册"));
            }
        }
        // 最后一次await后重新复核目录，避免等待pin/status期间插入同名项。
        let snapshot_generation = self.next.get();
        let status = self.runtime.status().await?;
        self.validate_conflicts(
            &caller,
            &status,
            snapshot_generation,
            &names,
            &shortcuts,
        )?;
        let start = self.next.get();
        let end = start
            .checked_add(registrations.len() as u64)
            .ok_or_else(|| foreign("命令generation耗尽"))?;
        let mut receipts = Vec::with_capacity(registrations.len());
        let entries = registrations
            .into_iter()
            .enumerate()
            .map(|(index, registration)| {
                let mut spec = registration.spec;
                spec.generation = start + index as u64;
                receipts.push((spec.name.clone(), spec.generation));
                Entry {
                    spec,
                    owner: caller.core_owner(),
                    callback: registration.callback.object,
                    completer: registration
                        .completer
                        .map(|object| object.object),
                    trusted,
                }
            })
            .collect();
        self.entries.insert_batch(entries, &caller)?;
        self.next.set(end);
        let identity = caller.identity();
        // 清理回执先构造；通知失败仍把原undo交回core。
        let registry = self.clone();
        let mut effect = Effect::new(
            Wire::Null,
            Box::new(move |context| {
                Box::pin(async move {
                    let removed = receipts
                        .into_iter()
                        .filter(|(name, generation)| {
                            registry.entries.remove_generation(
                                name,
                                identity,
                                *generation,
                            )
                        })
                        .collect::<Vec<_>>();
                    if removed.is_empty() {
                        return Ok(());
                    }
                    super::super::desktop::touch(&registry.changes);
                    let desktop = registry.desktop.borrow().clone();
                    let mut failure = None;
                    if let Some(desktop) = desktop {
                        for (name, generation) in removed {
                            if let Err(error) = desktop
                                .in_context(context.clone())
                                .commands_changed(name, generation)
                                .await
                            {
                                failure.get_or_insert(error);
                            }
                        }
                    }
                    failure.map_or(Ok(()), Err)
                })
            }),
        );
        let desktop = self.desktop.borrow().clone();
        effect.value = if let Some(desktop) = desktop {
            desktop
                .in_context(caller)
                .commands_dirty()
                .await
                .map(|_| Wire::Null)
        } else {
            Ok(Wire::Null)
        };
        super::super::desktop::touch(&self.changes);
        Ok(effect)
    }

    /// 快照后的新登记始终参与冲突校验，直到同步插入前保持无await。
    pub(super) fn validate_conflicts(
        &self,
        caller: &GuestContext,
        status: &composition_core::Snapshot,
        snapshot_generation: u64,
        names: &BTreeSet<String>,
        shortcuts: &HashSet<(KeyCode, KeyModifiers)>,
    ) -> composition_compat::Result<()> {
        for entry in self.entries.all() {
            let identity = entry.owner.identity();
            let live = entry.spec.generation >= snapshot_generation
                || status.get(identity.fiber).is_some_and(|fiber| {
                    !fiber.retired && fiber.epoch == identity.epoch
                });
            let replaceable =
                caller.view().publication().is_some_and(|publication| {
                    !publication.is_visible() && publication.replaces(identity)
                });
            if !live || replaceable {
                continue;
            }
            if names.contains(&entry.spec.name) {
                return Err(foreign("命令名已注册"));
            }
            if let Some(shortcut) = &entry.spec.shortcut {
                let key = parse_key(shortcut).map_err(foreign)?;
                if shortcuts.contains(&(key.code, key.modifiers)) {
                    return Err(foreign("扩展快捷键重复"));
                }
            }
        }
        Ok(())
    }
}

fn validate_registration(
    registration: &Registration,
    trusted: bool,
) -> composition_compat::Result<()> {
    let spec = &registration.spec;
    validate(spec).map_err(foreign)?;
    for argument in spec.syntax.routes.iter().flat_map(|route| {
        route.arguments.iter().chain(
            route
                .options
                .iter()
                .filter_map(|option| option.value.as_ref()),
        )
    }) {
        let crate::command_syntax::ArgumentKind::Path { base, .. } =
            &argument.kind
        else {
            continue;
        };
        if !trusted && *base != crate::command_syntax::PathBase::Configuration {
            return Err(foreign("公共命令不能授予宿主文件系统候选源"));
        }
        if *base == crate::command_syntax::PathBase::Configuration
            && registration.completer.is_none()
        {
            return Err(foreign("配置相对路径必须由命令自有补全器提供候选"));
        }
    }
    Ok(())
}
