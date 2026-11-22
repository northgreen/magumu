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
mod failure;
mod management;
pub use failure::ThemeFailure;
mod configuration;
mod source;
pub use management::{GroupDiagnostic, ThemeSettings, ThemeStatus};
pub use management::{MANAGEMENT, ThemeManager, ThemeManagerClient};
pub const HIGHLIGHTS: &str = "ui.highlights/v2";
pub const THEME: &str = "ui.theme/v2";
pub const CONTROL: &str = "ui.theme_control/v2";

#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.highlights.snapshot", version = 2)]
pub struct HighlightsSnapshot {
    pub groups: Vec<Declaration>,
    pub unassigned: Vec<String>,
}

#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.theme.snapshot", version = 2)]
pub struct ThemeSnapshot {
    pub revision: u64,
    pub theme: Theme,
}
#[cfg(test)]
mod contract_tests {
    use super::*;
    use composition_compat::Shape;
    #[test]
    fn generated_appearance_services_keep_previous_contracts() {
        let mut declarations = contract(
            "highlights",
            vec![
                ("declare", vec![Shape::String], Shape::Null),
                ("snapshot", vec![], Shape::String),
            ],
        );
        let mut theme = contract("theme", vec![("snapshot", vec![], Shape::String)]);
        let mut colors = contract(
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
        use composition_compat::ComponentValue;
        declarations.interface.major = 2;
        theme.interface.major = 2;
        colors.interface.major = 2;
        declarations.methods.get_mut("declare").unwrap().arguments =
            vec![Vec::<Declaration>::shape(&mut declarations.types)];
        declarations.methods.get_mut("snapshot").unwrap().output =
            HighlightsSnapshot::shape(&mut declarations.types);
        theme.methods.get_mut("snapshot").unwrap().output = ThemeSnapshot::shape(&mut theme.types);
        colors.methods.get_mut("replace").unwrap().arguments[1] = Theme::shape(&mut colors.types);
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
#[derive(composition_host::Component)]
pub struct HighlightsService {
    #[input]
    appearance: Appearance,
}
#[component_interface(namespace = "ui", name = "highlights", version = 2)]
impl HighlightsService {
    pub async fn declare(
        &self,
        caller: GuestContext,
        groups: Vec<Declaration>,
    ) -> Result<TypedEffect<()>> {
        let _lease = caller.core_owner().pin_live().await?;
        self.appearance.declare(caller.identity(), groups)
    }
    pub fn snapshot(&self) -> Result<HighlightsSnapshot> {
        let state = self.appearance.state.borrow();
        let groups = state
            .declarations
            .values()
            .flatten()
            .cloned()
            .collect::<Vec<_>>();
        let unassigned = state.resolved.unassigned(groups.iter());
        Ok(HighlightsSnapshot { groups, unassigned })
    }
}
pub struct ThemeViewService {
    appearance: Appearance,
}
#[component_interface(namespace = "ui", name = "theme", version = 2)]
impl ThemeViewService {
    pub fn snapshot(&self) -> Result<ThemeSnapshot> {
        let state = self.appearance.state.borrow();
        Ok(ThemeSnapshot {
            revision: state.resolved.revision,
            theme: state.theme.clone(),
        })
    }
}
pub struct ThemeControlService {
    appearance: Appearance,
}
#[component_interface(namespace = "ui", name = "theme_control", version = 2)]
impl ThemeControlService {
    pub async fn replace(&self, expected: u64, input: Theme) -> Result<u64> {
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
    settings: ThemeSettings,
    provider_theme: Theme,
    provider_revision: Option<u64>,
    versioned_source: bool,
    applied_source: Option<BindingId>,
    applied_provider_revision: Option<u64>,
    source_error: Option<String>,
    suppressed_source: Option<BindingId>,
    source_request: u64,
}
/// 只交给可信原生装配器；组件只能通过获授的契约访问声明或主题控制接口
#[derive(Clone)]
pub struct Appearance {
    source_dirty: Rc<std::cell::Cell<bool>>,
    state: Rc<RefCell<State>>,
    changes: watch::Sender<u64>,
    terminal: crate::scene::highlight::TerminalColors,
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
    fn declare(&self, owner: BindingId, groups: Vec<Declaration>) -> Result<TypedEffect<()>> {
        if groups
            .iter()
            .map(|group| group.name.len() + group.purpose.len())
            .sum::<usize>()
            > 1_048_576
        {
            return Err(foreign("高亮声明超过1MiB"));
        }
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
    async fn replace(&self, expected: u64, input: Theme) -> Result<u64> {
        let mut settings = self.state.borrow().settings.clone();
        settings.theme = "provider".into();
        let (theme, resolved) = self
            .compile_candidate(expected, input.clone(), &settings)
            .await?;
        let revision = self.commit_theme(expected, theme, resolved)?;
        self.state.borrow_mut().provider_theme = input;
        self.state.borrow_mut().settings = settings;
        self.state.borrow_mut().applied_source = None;
        self.state.borrow_mut().applied_provider_revision = None;
        Ok(revision)
    }
    async fn compile_candidate(
        &self,
        expected: u64,
        mut base: Theme,
        settings: &ThemeSettings,
    ) -> Result<(Theme, Arc<ResolvedTheme>)> {
        base.palette.extend(settings.overrides.palette.clone());
        base.groups.extend(settings.overrides.groups.clone());
        Self::compile_theme(expected, base, settings.color_mode, self.terminal.clone()).await
    }
    async fn compile_theme(
        expected: u64,
        theme: Theme,
        mode: crate::scene::highlight::ColorMode,
        terminal: crate::scene::highlight::TerminalColors,
    ) -> Result<(Theme, Arc<ResolvedTheme>)> {
        if theme.payload_size() > 8_388_608 {
            return Err(foreign("主题超过8MiB"));
        }
        let revision = expected.checked_add(1).ok_or(Error::Closed)?;
        tokio::task::spawn_blocking(move || {
            let resolved = theme
                .compile(revision)
                .map_err(foreign)?
                .with_color_mode(mode, &terminal);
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
    application
        .interfaces()
        .declare_contract(super::theme_provider::revisioned_contract())?;
    let appearance = Appearance {
        source_dirty: Rc::new(std::cell::Cell::new(true)),
        state: Rc::new(RefCell::new(State::default())),
        changes,
        terminal: crate::scene::highlight::TerminalColors::from_env(),
    };
    application
        .install_in::<HighlightsService>(
            parent,
            HighlightsServiceInputs {
                appearance: appearance.clone(),
            },
        )
        .await?;
    application
        .install_in::<ThemeAssembly>(
            parent,
            ThemeAssemblyInputs {
                appearance: appearance.clone(),
                application: application.clone(),
            },
        )
        .await?;
    Ok(appearance)
}
#[derive(composition_host::Component)]
#[component(
    contracts=vec![theme_contract(), control_contract(), ThemeManager::contract()],
    exports=export_theme
)]
struct ThemeAssembly {
    #[input]
    appearance: Appearance,
    #[input]
    application: Application,
}
fn export_theme(
    instance: Rc<ThemeAssembly>,
    owner: GuestContext,
    executor: composition_compat::LocalExecutor,
) -> Result<Vec<composition_compat::Object>> {
    let read = Rc::new(ThemeViewService {
        appearance: instance.appearance.clone(),
    })
    .export(&executor, owner.clone())?;
    let write = Rc::new(ThemeControlService {
        appearance: instance.appearance.clone(),
    })
    .export(&executor, owner.clone())?;
    let manager = Rc::new(ThemeManager {
        appearance: instance.appearance.clone(),
        application: instance.application.clone(),
        owner: owner.clone(),
    })
    .export(&executor, owner)?;
    Ok(vec![read, write, manager])
}
