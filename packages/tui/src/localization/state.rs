//! 资源归属沿用附属目录的Publication屏障；候选资源不提前进入公共视图。
use super::{Registration, Status, View, resources};
use crate::components::{OwnedRegistration, Registrations};
use composition_compat::{GuestContext, TypedEffect};
use composition_core::BindingId;
use magumu_i18n::{Catalog, CatalogBuilder, Error, Locale};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use tokio::sync::watch;

#[derive(Clone)]
struct Entry {
    owner: BindingId,
    registration: Registration,
}
impl OwnedRegistration for Entry {
    fn identity(&self) -> BindingId {
        self.owner
    }
}

struct State {
    entries: Registrations<String, Entry>,
    overrides: Vec<Registration>,
    catalog: Catalog,
    language: Locale,
    revision: u64,
    directory_revision: u64,
}

/// 原生UI和受管门面共用的唯一语言权威，不写入业务Snapshot。
#[derive(Clone)]
pub struct Localization {
    state: Rc<RefCell<State>>,
    changes: watch::Sender<u64>,
}

impl Localization {
    pub(crate) fn new(changes: watch::Sender<u64>) -> Self {
        Self {
            state: Rc::new(RefCell::new(State {
                entries: Registrations::default(),
                overrides: vec![],
                catalog: resources::builtin().clone(),
                language: Locale::Chinese,
                revision: 1,
                directory_revision: 0,
            })),
            changes,
        }
    }

    /// 只在准备或组件方法中调用；Frame持有已经冻结的View。
    pub(crate) fn view(&self) -> Result<(u64, View), Error> {
        let mut state = self.state.borrow_mut();
        state.refresh()?;
        Ok((
            state.revision,
            View {
                catalog: state.catalog.clone(),
                language: state.language,
            },
        ))
    }

    pub(crate) fn status(&self) -> Result<Status, Error> {
        let mut state = self.state.borrow_mut();
        state.refresh()?;
        let mut namespaces = vec!["ui".into()];
        namespaces.extend(state.entries.borrow().keys().cloned());
        Ok(Status {
            language: state.language,
            revision: state.revision,
            namespaces,
        })
    }

    pub(crate) fn view_for(
        &self,
        caller: &GuestContext,
    ) -> Result<View, Error> {
        if caller
            .view()
            .publication()
            .is_none_or(|publication| publication.is_visible())
        {
            return self.view().map(|(_, view)| view);
        }
        let mut state = self.state.borrow_mut();
        state.refresh()?;
        let owned = state
            .entries
            .owned_entries(caller.identity())
            .into_values()
            .map(|entry| entry.registration)
            .collect::<Vec<_>>();
        Ok(View {
            catalog: state.compile(state.revision, &state.overrides, &owned)?,
            language: state.language,
        })
    }

    pub(crate) fn select(
        &self,
        expected: u64,
        language: Locale,
    ) -> Result<u64, Error> {
        let mut state = self.state.borrow_mut();
        state.refresh()?;
        if expected != state.revision {
            return Err(Error::RevisionConflict {
                expected,
                actual: state.revision,
            });
        }
        if language != state.language {
            state.revision = next(state.revision)?;
            state.language = language;
        }
        let revision = state.revision;
        drop(state);
        self.notify();
        Ok(revision)
    }

    pub(crate) fn configure(
        &self,
        language: Locale,
        overrides: Vec<Registration>,
    ) -> Result<(), Error> {
        // 即使所属扩展还未加载，也要检查显式资源的语法和总量。
        let mut validation = CatalogBuilder::default();
        for entry in &overrides {
            append(&mut validation, entry, true)?;
        }
        let mut state = self.state.borrow_mut();
        let revision = next(state.revision)?;
        let catalog = state.compile(revision, &overrides, &[])?;
        state.catalog = catalog;
        state.overrides = overrides;
        state.language = language;
        state.revision = revision;
        state.directory_revision = state.entries.revision();
        drop(state);
        self.notify();
        Ok(())
    }

    pub(crate) fn register(
        &self,
        caller: &GuestContext,
        registration: Registration,
    ) -> composition_compat::Result<TypedEffect<Result<(), Error>>> {
        let key = registration.namespace.clone();
        let owner = caller.identity();
        let mut state = self.state.borrow_mut();
        if key == "ui"
            || (state.entries.borrow().contains_key(&key)
                && !state.entries.can_replace(&key, caller))
        {
            return Ok(TypedEffect::read(Err(Error::DuplicateMessage(key))));
        }
        if let Err(error) = state.compile(
            next(state.revision).map_err(foreign)?,
            &state.overrides,
            std::slice::from_ref(&registration),
        ) {
            return Ok(TypedEffect::read(Err(error)));
        }
        state.entries.insert(
            key.clone(),
            Entry {
                owner,
                registration,
            },
            caller,
        )?;
        let pending = caller
            .view()
            .publication()
            .is_some_and(|publication| !publication.is_visible());
        if !pending {
            state.rebuild().map_err(foreign)?;
        }
        drop(state);
        self.notify();
        let localization = self.clone();
        Ok(TypedEffect::new(
            Ok(()),
            Box::new(move |_| {
                Box::pin(async move {
                    let mut state = localization.state.borrow_mut();
                    if state.entries.remove_owned(&key, owner) {
                        state.rebuild().map_err(foreign)?;
                    }
                    drop(state);
                    localization.notify();
                    Ok(())
                })
            }),
        ))
    }

    fn notify(&self) {
        self.changes
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }
}

impl State {
    fn refresh(&mut self) -> Result<(), Error> {
        if self.entries.revision() != self.directory_revision {
            self.rebuild()?;
        }
        Ok(())
    }

    fn rebuild(&mut self) -> Result<(), Error> {
        let revision = next(self.revision)?;
        let catalog = self.compile(revision, &self.overrides, &[])?;
        self.catalog = catalog;
        self.revision = revision;
        self.directory_revision = self.entries.revision();
        Ok(())
    }

    fn compile(
        &self,
        revision: u64,
        overrides: &[Registration],
        candidates: &[Registration],
    ) -> Result<Catalog, Error> {
        let mut builder = resources::builder();
        let mut entries = self
            .entries
            .borrow()
            .iter()
            .map(|(key, value)| (key.clone(), value.registration.clone()))
            .collect::<BTreeMap<_, _>>();
        for candidate in candidates {
            entries.insert(candidate.namespace.clone(), candidate.clone());
        }
        for entry in entries.values() {
            append(&mut builder, entry, false)?;
        }
        for entry in overrides {
            if entry.namespace == "ui" || entries.contains_key(&entry.namespace)
            {
                append(&mut builder, entry, true)?;
            }
        }
        builder.build(revision)
    }
}

fn append(
    builder: &mut CatalogBuilder,
    entry: &Registration,
    replace: bool,
) -> Result<(), Error> {
    for resource in &entry.resources {
        if replace {
            builder.override_resource(
                &entry.namespace,
                resource.language,
                resource.text.clone(),
            )?;
        } else {
            builder.register(
                &entry.namespace,
                resource.language,
                resource.text.clone(),
            )?;
        }
    }
    Ok(())
}

fn next(revision: u64) -> Result<u64, Error> {
    revision
        .checked_add(1)
        .ok_or_else(|| Error::Limit("locale revision".into()))
}

fn foreign(error: impl std::fmt::Display) -> composition_compat::Error {
    composition_compat::Error::InvalidOperation(error.to_string())
}
