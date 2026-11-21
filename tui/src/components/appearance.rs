//! 高亮声明属于内容组件；样式赋值属于独立主题控制能力。二者不共享写入接口
use crate::scene::highlight::{Declaration, ResolvedTheme, Theme};
use composition_compat::{
    Contract, Error, ExportObject, GuestContext, Result, TypedEffect, component_interface,
};
use composition_core::BindingId;
use composition_host::Application;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::Arc,
};
use tokio::sync::watch;
mod source;
pub const HIGHLIGHTS: &str = "ui.highlights/v1";
pub const THEME: &str = "ui.theme/v1";
pub const CONTROL: &str = "ui.theme_control/v1";
#[cfg(test)]
mod contract_tests {
    use super::*;
    use composition_compat::Shape;
    #[test]
    fn generated_appearance_services_keep_previous_contracts() {
        let declarations = contract(
            "highlights",
            vec![
                ("declare", vec![Shape::String], Shape::Null),
                ("snapshot", vec![], Shape::String),
            ],
        );
        let theme = contract("theme", vec![("snapshot", vec![], Shape::String)]);
        let colors = contract(
            "theme_control",
            vec![(
                "replace",
                vec![
                    Shape::Integer {
                        signed: false,
                        bits: 64,
                    },
                    Shape::String,
                ],
                Shape::Integer {
                    signed: false,
                    bits: 64,
                },
            )],
        );
        assert_eq!(
            highlights_contract().fingerprint().unwrap(),
            declarations.fingerprint().unwrap()
        );
        assert_eq!(
            theme_contract().fingerprint().unwrap(),
            theme.fingerprint().unwrap()
        );
        assert_eq!(
            control_contract().fingerprint().unwrap(),
            colors.fingerprint().unwrap()
        );
    }
}
pub struct HighlightsService {
    appearance: Appearance,
}
#[component_interface(namespace = "ui", name = "highlights", version = 1)]
impl HighlightsService {
    pub async fn declare(&self, caller: GuestContext, input: String) -> Result<TypedEffect<()>> {
        let _lease = caller.core_owner().pin_live().await?;
        self.appearance.declare(caller.identity(), &input)
    }
    pub fn snapshot(&self) -> Result<String> {
        let state = self.appearance.state.borrow();
        let groups = state.declarations.values().flatten().collect::<Vec<_>>();
        let missing = state.resolved.unassigned(groups.iter().copied());
        Ok(serde_json::json!({"groups":groups,"unassigned":missing}).to_string())
    }
}
pub struct ThemeViewService {
    appearance: Appearance,
}
#[component_interface(namespace = "ui", name = "theme", version = 1)]
impl ThemeViewService {
    pub fn snapshot(&self) -> Result<String> {
        let state = self.appearance.state.borrow();
        Ok(serde_json::json!({"revision":state.resolved.revision,"theme":state.theme}).to_string())
    }
}
pub struct ThemeControlService {
    appearance: Appearance,
}
#[component_interface(namespace = "ui", name = "theme_control", version = 1)]
impl ThemeControlService {
    pub async fn replace(&self, expected: u64, input: String) -> Result<u64> {
        self.appearance.replace(expected, input).await
    }
}
#[derive(Default)]
struct State {
    source: Option<BindingId>,
    next: u64,
    declarations: BTreeMap<(BindingId, u64), Vec<Declaration>>,
    theme: Theme,
    resolved: Arc<ResolvedTheme>,
}
/// 只交给可信原生装配器；组件只能通过获授的契约访问声明或主题控制接口
#[derive(Clone)]
pub struct Appearance {
    source_dirty: Rc<std::cell::Cell<bool>>,
    state: Rc<RefCell<State>>,
    changes: watch::Sender<u64>,
}
impl Appearance {
    pub fn groups(&self, owner: BindingId) -> BTreeSet<String> {
        self.state
            .borrow()
            .declarations
            .iter()
            .filter(|((identity, _), _)| *identity == owner)
            .flat_map(|(_, groups)| groups.iter().map(|group| group.name.clone()))
            .collect()
    }
    pub fn theme(&self) -> Arc<ResolvedTheme> {
        self.state.borrow().resolved.clone()
    }
    fn notify(&self) {
        self.changes
            .send_modify(|version| *version = version.wrapping_add(1));
    }
    fn declare(&self, owner: BindingId, input: &str) -> Result<TypedEffect<()>> {
        if input.len() > 1_048_576 {
            return Err(foreign("高亮声明超过1MiB"));
        }
        let groups: Vec<Declaration> = serde_json::from_str(input).map_err(foreign)?;
        if groups.len() > 256 {
            return Err(foreign("一次最多声明256个高亮组"));
        }
        let mut names = BTreeSet::new();
        for group in &groups {
            group.validate().map_err(foreign)?;
            if !names.insert(&group.name) {
                return Err(foreign("批次中高亮组重复"));
            }
        }
        let key = {
            let mut state = self.state.borrow_mut();
            if state.declarations.values().map(Vec::len).sum::<usize>() + groups.len() > 4096 {
                return Err(foreign("高亮组声明总数超过4096"));
            }
            state.next = state.next.checked_add(1).ok_or(Error::Closed)?;
            let key = (owner, state.next);
            state.declarations.insert(key, groups);
            key
        };
        self.notify();
        let directory = self.clone();
        Ok(TypedEffect::new(
            (),
            Box::new(move |_| {
                Box::pin(async move {
                    directory.state.borrow_mut().declarations.remove(&key);
                    directory.notify();
                    Ok(())
                })
            }),
        ))
    }
    async fn replace(&self, expected: u64, input: String) -> Result<u64> {
        let (theme, resolved) = Self::compile_theme(expected, input).await?;
        self.commit_theme(expected, theme, resolved)
    }
    async fn compile_theme(expected: u64, input: String) -> Result<(Theme, Arc<ResolvedTheme>)> {
        if input.len() > 8_388_608 {
            return Err(foreign("主题超过8MiB"));
        }
        let revision = expected.checked_add(1).ok_or(Error::Closed)?;
        tokio::task::spawn_blocking(move || {
            let theme: Theme = serde_json::from_str(&input).map_err(foreign)?;
            let resolved = theme.compile(revision).map_err(foreign)?;
            Ok::<_, Error>((theme, Arc::new(resolved)))
        })
        .await
        .map_err(foreign)?
    }
    fn commit_theme(
        &self,
        expected: u64,
        theme: Theme,
        resolved: Arc<ResolvedTheme>,
    ) -> Result<u64> {
        let revision = resolved.revision;
        let mut state = self.state.borrow_mut();
        let actual = state.resolved.revision;
        if expected != actual {
            return Err(Error::RevisionConflict { expected, actual });
        }
        state.theme = theme;
        state.resolved = resolved;
        drop(state);
        self.notify();
        Ok(revision)
    }
}
fn foreign(error: impl std::fmt::Display) -> Error {
    Error::Script(error.to_string())
}
#[cfg(test)]
fn contract(
    name: &str,
    methods: Vec<(
        &str,
        Vec<composition_compat::Shape>,
        composition_compat::Shape,
    )>,
) -> Contract {
    use composition_compat::{InterfaceId, Method};
    Contract {
        interface: InterfaceId {
            namespace: "ui".into(),
            name: name.into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: methods
            .into_iter()
            .map(|(name, arguments, output)| (name.into(), Method { arguments, output }))
            .collect(),
    }
}
pub fn highlights_contract() -> Contract {
    HighlightsService::contract()
}
pub fn theme_contract() -> Contract {
    ThemeViewService::contract()
}
pub fn control_contract() -> Contract {
    ThemeControlService::contract()
}
pub async fn install(
    application: &Application,
    parent: &GuestContext,
    changes: watch::Sender<u64>,
) -> Result<Appearance> {
    let appearance = Appearance {
        source_dirty: Rc::new(std::cell::Cell::new(true)),
        state: Rc::new(RefCell::new(State::default())),
        changes,
    };
    let declarations = appearance.clone();
    application
        .provide_in(
            parent,
            highlights_contract(),
            vec![],
            move |owner, executor| {
                let service = Rc::new(HighlightsService {
                    appearance: declarations.clone(),
                });
                Box::pin(async move { service.export(&executor, owner) })
            },
        )
        .await?;
    let colors = appearance.clone();
    application
        .provide_bundle_in(
            parent,
            vec![theme_contract(), control_contract()],
            vec![],
            move |owner, executor| {
                let colors = colors.clone();
                Box::pin(async move {
                    let read = Rc::new(ThemeViewService {
                        appearance: colors.clone(),
                    })
                    .export(&executor, owner.clone())?;
                    let write = Rc::new(ThemeControlService { appearance: colors })
                        .export(&executor, owner)?;
                    Ok(vec![read, write])
                })
            },
        )
        .await?;
    Ok(appearance)
}
