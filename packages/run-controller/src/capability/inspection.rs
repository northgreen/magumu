//! 只读工具组副本；提供者代次更新只作用于检查副本。
use super::*;
use magumu_session_api::tool_inspection::InspectedToolGroup;

#[derive(Clone)]
pub(crate) struct FrozenDirectory {
    pub directory: Directory,
    registered: BTreeMap<String, Entry>,
}

impl Directory {
    pub(crate) async fn freeze_inspection(&self) -> Result<FrozenDirectory> {
        let (registered, runtime) = {
            let state = self.0.borrow();
            (state.entries.clone(), state.runtime.clone())
        };
        let mut entries = registered.clone();
        if let Some(runtime) = runtime {
            let status = runtime
                .status()
                .await
                .map_err(|error| Error::Protocol(error.to_string()))?;
            for entry in entries.values_mut() {
                if let Some(owner) = entry.owner {
                    entry.live = status.get(owner.fiber).is_some_and(|fiber| {
                        fiber.epoch == owner.epoch
                            && !fiber.retired
                            && fiber.state
                                == composition_core::FiberState::Active
                    });
                }
            }
        }
        let frozen = FrozenDirectory {
            directory: Directory(Rc::new(RefCell::new(State {
                entries,
                ..State::default()
            }))),
            registered,
        };
        frozen.check_registration(self)?;
        Ok(frozen)
    }

    pub(crate) fn inspection_groups(
        &self,
        role: &Role,
        _selection: &Selection,
    ) -> Vec<InspectedToolGroup> {
        let state = self.0.borrow();
        let mut selected = std::collections::BTreeSet::new();
        let mut queue = role.capabilities.clone();
        while let Some(name) = queue.pop() {
            let Some(entry) = state.entries.get(&name) else {
                continue;
            };
            if !entry.approved
                || !entry.live
                || entry.pending
                || role.disabled_capabilities.contains(&name)
                || !selected.insert(name)
            {
                continue;
            }
            queue.extend(entry.definition.members.iter().filter_map(
                |member| match member {
                    Member::Capability(name) => Some(name.clone()),
                    Member::Tool(_) => None,
                },
            ));
        }
        state
            .entries
            .values()
            .map(|entry| InspectedToolGroup {
                definition: entry.definition.clone(),
                revision: entry.revision,
                approved: entry.approved,
                live: entry.live,
                pending: entry.pending,
                selected: entry.approved
                    && entry.live
                    && !entry.pending
                    && !role
                        .disabled_capabilities
                        .contains(&entry.definition.name)
                    && selected.contains(&entry.definition.name),
            })
            .collect()
    }
}

impl FrozenDirectory {
    pub(crate) fn check_registration(&self, current: &Directory) -> Result<()> {
        if self.registered == current.0.borrow().entries {
            return Ok(());
        }
        Err(Error::InvalidTransition(
            "工具组目录变化，请重新检视".into(),
        ))
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        self.registered == other.registered
            && self.directory.0.borrow().entries
                == other.directory.0.borrow().entries
    }
}
