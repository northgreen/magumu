//! 高亮声明属于内容组件；样式赋值属于独立主题控制能力。二者不共享写入接口
use crate::scene::highlight::{Declaration, ResolvedTheme, Theme};
use composition_compat::{
    Contract, Error, ExportObject, GuestContext, Result, TypedEffect,
    component_interface,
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
mod registry;
mod source;
pub use management::{GroupDiagnostic, ThemeSettings, ThemeStatus};
pub use management::{MANAGEMENT, ThemeManager, ThemeManagerClient};
use registry::RegisteredTheme;
/// 内容组件可持有的高亮用途声明接口
pub const HIGHLIGHTS: &str = "ui.highlights/v2";
/// 只读主题快照接口
pub const THEME: &str = "ui.theme/v2";
/// 受限主题替换接口，不能由普通内容清单授予
pub const CONTROL: &str = "ui.theme_control/v2";

#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.highlights.snapshot", version = 2)]
/// 当前所有owner的声明和缺失赋值诊断
pub struct HighlightsSnapshot {
    /// 有效用途声明，允许不同owner声明同一组名
    pub groups: Vec<Declaration>,
    /// 去重、排序后的未赋值组名
    pub unassigned: Vec<String>,
}

#[derive(composition_compat::ComponentValue)]
#[component_value(name = "ui.theme.snapshot", version = 2)]
/// 一次原子读取的主题定义及有效版本
pub struct ThemeSnapshot {
    /// 最后有效主题版本
    pub revision: u64,
    /// 已应用provider/用户覆盖后的定义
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
        let mut theme =
            contract("theme", vec![("snapshot", vec![], Shape::String)]);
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
        theme.methods.get_mut("snapshot").unwrap().output =
            ThemeSnapshot::shape(&mut theme.types);
        colors.methods.get_mut("replace").unwrap().arguments[1] =
            Theme::shape(&mut colors.types);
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
/// 按调用owner管理用途声明，撤销回执不影响其他owner
#[derive(composition_host::Component)]
pub struct HighlightsService {
    #[input]
    appearance: Appearance,
}
#[component_interface(namespace = "ui", name = "highlights", version = 2)]
impl HighlightsService {
    /// pin活跃调用者，验证有界声明并返回精确清理回执；不接受颜色或链接
    pub async fn declare(
        &self,
        caller: GuestContext,
        groups: Vec<Declaration>,
    ) -> Result<TypedEffect<()>> {
        let _lease = caller.core_owner().pin_live().await?;
        self.appearance.declare(caller.identity(), groups)
    }
    /// 同步读取声明与当前主题缺失赋值，不改变内容或主题版本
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
/// 不含写入权限的主题只读门面
pub struct ThemeViewService {
    appearance: Appearance,
}
#[component_interface(namespace = "ui", name = "theme", version = 2)]
impl ThemeViewService {
    /// 原子克隆最后有效定义和版本，不触发provider读取
    pub fn snapshot(&self) -> Result<ThemeSnapshot> {
        let state = self.appearance.state.borrow();
        Ok(ThemeSnapshot {
            revision: state.resolved.revision,
            theme: state.theme.clone(),
        })
    }
}
/// 受限v2主题控制门面，与Appearance共享同一主题权威
pub struct ThemeControlService {
    appearance: Appearance,
}
#[component_interface(namespace = "ui", name = "theme_control", version = 2)]
impl ThemeControlService {
    /// 先在计算池完整编译再按expected提交；冲突返回RevisionConflict并保留旧主题
    pub async fn replace(&self, expected: u64, input: Theme) -> Result<u64> {
        self.appearance.replace(expected, input).await
    }
}
#[derive(Default)]
struct State {
    source: Option<BindingId>,
    next: u64,
    declarations: BTreeMap<(BindingId, u64), Vec<Declaration>>,
    registered: BTreeMap<String, RegisteredTheme>,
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
    /// 返回原owner当前有效的用途组集合，用于候选树提交校验
    pub fn groups(&self, owner: BindingId) -> BTreeSet<String> {
        self.state
            .borrow()
            .declarations
            .iter()
            .filter(|((identity, _), _)| *identity == owner)
            .flat_map(|(_, groups)| {
                groups.iter().map(|group| group.name.clone())
            })
            .collect()
    }
    /// 共享最后有效编译主题，不请求provider或推进内容版本
    pub fn theme(&self) -> Arc<ResolvedTheme> {
        self.state.borrow().resolved.clone()
    }
    fn notify(&self) {
        self.changes
            .send_modify(|version| *version = version.wrapping_add(1));
    }
    fn declare(
        &self,
        owner: BindingId,
        groups: Vec<Declaration>,
    ) -> Result<TypedEffect<()>> {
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
            if state.declarations.values().map(Vec::len).sum::<usize>()
                + groups.len()
                > 4096
            {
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
        let request = self
            .state
            .borrow()
            .source_request
            .checked_add(1)
            .ok_or(Error::Closed)?;
        let revision = self.commit_theme(expected, theme, resolved)?;
        let mut state = self.state.borrow_mut();
        state.provider_theme = input;
        state.settings = settings;
        state.applied_source = None;
        state.applied_provider_revision = None;
        // 显式替换核销此前的发现和读取；后续来源变化仍沿原刷新路径。
        state.source_request = request;
        self.source_dirty.set(false);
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
        Self::compile_theme(
            expected,
            base,
            settings.color_mode,
            self.terminal.clone(),
        )
        .await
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
            .map(|(name, arguments, output)| {
                (name.into(), Method { arguments, output })
            })
            .collect(),
    }
}
/// 用途声明服务契约
pub fn highlights_contract() -> Contract {
    HighlightsService::contract()
}
/// 只读主题服务契约
pub fn theme_contract() -> Contract {
    ThemeViewService::contract()
}
/// 受限v2替换服务契约
pub fn control_contract() -> Contract {
    ThemeControlService::contract()
}
/// 在宿主父作用域下装配统一Appearance和各权限门面；错误保留组件错误类型
pub async fn install(
    application: &Application,
    parent: &GuestContext,
    changes: watch::Sender<u64>,
) -> Result<Appearance> {
    application
        .interfaces()
        .declare_contract(super::theme_provider::revisioned_contract())?;
    application
        .interfaces()
        .declare_contract(super::theme_registry::ThemeDefinitions::contract())?;
    let appearance = Appearance {
        source_dirty: Rc::new(std::cell::Cell::new(true)),
        state: Rc::new(RefCell::new(State::default())),
        changes,
        terminal: crate::scene::highlight::TerminalColors::from_env(),
    };
    appearance.configure(0, ThemeSettings::default()).await?;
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
    contracts=theme_contracts(),
    exports=export_theme
)]
struct ThemeAssembly {
    #[input]
    appearance: Appearance,
    #[input]
    application: Application,
}
fn theme_contracts() -> Vec<Contract> {
    vec![
        theme_contract(),
        control_contract(),
        ThemeManager::contract(),
        super::theme_registry::ThemeRegistry::contract(),
    ]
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
    .export(&executor, owner.clone())?;
    let registry = Rc::new(super::theme_registry::ThemeRegistry::new(
        instance.appearance.clone(),
    ))
    .export(&executor, owner)?;
    Ok(vec![read, write, manager, registry])
}
