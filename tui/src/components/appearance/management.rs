//! 配置、命令和provider共同使用的唯一权威；异步编译完成后只作一次CAS发布
use super::*;
use crate::components::theme_provider;
use crate::scene::highlight::ColorMode;

/// `provider` 跟随扩展，否则为内置名称。覆盖同名assignment整体替换，不作局部混合
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    composition_compat::ComponentValue,
)]
#[component_value(name = "ui.theme.settings", version = 1)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeSettings {
    pub theme: String,
    pub overrides: Theme,
    pub color_mode: ColorMode,
}
impl Default for ThemeSettings {
    fn default() -> Self {
        Self {
            theme: "provider".into(),
            overrides: Theme::default(),
            color_mode: ColorMode::Auto,
        }
    }
}

#[derive(Clone, Debug, composition_compat::ComponentValue)]
#[component_value(name = "ui.theme.status", version = 1)]
pub struct ThemeStatus {
    pub revision: u64,
    pub settings: ThemeSettings,
    pub provider: Option<String>,
    pub provider_revision: Option<u64>,
    pub attempted_provider: Option<String>,
    pub attempted_provider_revision: Option<u64>,
    pub source_error: Option<String>,
    pub effective_color_mode: ColorMode,
    pub theme: Theme,
    pub diagnostics: Vec<GroupDiagnostic>,
}

#[derive(Clone, Debug, composition_compat::ComponentValue)]
#[component_value(name = "ui.theme.group_diagnostic", version = 1)]
pub struct GroupDiagnostic {
    pub group: String,
    pub assigned: bool,
    pub assignment_source: String,
    pub declarations: Vec<String>,
}

impl Appearance {
    pub fn list(&self) -> Vec<String> {
        std::iter::once("provider")
            .chain(theme_provider::BUILTINS.iter().copied())
            .map(str::to_owned)
            .collect()
    }

    /// 宿主配置入口；验证失败或期间另一次提交发生，保留整份旧状态
    pub async fn configure(&self, expected: u64, settings: ThemeSettings) -> Result<u64> {
        let base = if settings.theme == "provider" {
            self.state.borrow().provider_theme.clone()
        } else {
            theme_provider::builtin_theme(&settings.theme).map_err(foreign)?
        };
        let (theme, resolved) = self.compile_candidate(expected, base, &settings).await?;
        let revision = self.commit_theme(expected, theme, resolved)?;
        self.state.borrow_mut().settings = settings;
        if self.state.borrow().settings.theme == "provider" {
            self.state.borrow_mut().source = None;
            self.state.borrow_mut().suppressed_source = None;
            self.state.borrow_mut().versioned_source = false;
            self.source_changed();
        }
        Ok(revision)
    }

    pub async fn select(&self, expected: u64, name: &str) -> Result<u64> {
        let mut settings = self.state.borrow().settings.clone();
        settings.theme = name.into();
        self.configure(expected, settings).await
    }

    /// 显式重载允许旧v2提供者内部更新，不依赖提供者身份改变
    pub async fn reload(&self, application: &Application, parent: &GuestContext) -> Result<u64> {
        self.source_changed();
        self.state.borrow_mut().provider_revision = None;
        self.state.borrow_mut().source = None;
        self.state.borrow_mut().suppressed_source = None;
        self.state.borrow_mut().versioned_source = false;
        // 显式reload必须等待自己的快照，不把后台同身份在途读取当成已完成。
        self.refresh_source_with(application, parent, true).await?;
        Ok(self.theme().revision)
    }

    pub fn snapshot(&self) -> ThemeStatus {
        let state = self.state.borrow();
        let provider = state.applied_source.map(|id| format!("{id:?}"));
        ThemeStatus {
            revision: state.resolved.revision,
            settings: state.settings.clone(),
            provider,
            provider_revision: state.applied_provider_revision,
            attempted_provider: state.source.map(|id| format!("{id:?}")),
            attempted_provider_revision: state.provider_revision,
            source_error: state.source_error.clone(),
            effective_color_mode: self.terminal.resolve(state.settings.color_mode),
            theme: state.theme.clone(),
            diagnostics: diagnostics(&state),
        }
    }
}

pub const MANAGEMENT: &str = "ui.theme_control/v3";

pub struct ThemeManager {
    pub(super) appearance: Appearance,
    pub(super) application: Application,
    pub(super) owner: GuestContext,
}

#[component_interface(namespace = "ui", name = "theme_control", version = 3)]
impl ThemeManager {
    pub fn list(&self) -> Result<Vec<String>> {
        Ok(self.appearance.list())
    }
    pub fn snapshot(&self) -> Result<ThemeStatus> {
        Ok(self.appearance.snapshot())
    }
    pub async fn configure(
        &self,
        expected: u64,
        settings: ThemeSettings,
    ) -> Result<std::result::Result<u64, ThemeFailure>> {
        if !known_theme(&settings.theme) {
            return Ok(Err(ThemeFailure::UnknownTheme {
                name: settings.theme,
            }));
        }
        Ok(self
            .appearance
            .configure(expected, settings)
            .await
            .map_err(Into::into))
    }
    pub async fn select(
        &self,
        expected: u64,
        name: String,
    ) -> Result<std::result::Result<u64, ThemeFailure>> {
        if !known_theme(&name) {
            return Ok(Err(ThemeFailure::UnknownTheme { name }));
        }
        Ok(self
            .appearance
            .select(expected, &name)
            .await
            .map_err(Into::into))
    }
    pub async fn reload(&self) -> Result<std::result::Result<u64, ThemeFailure>> {
        Ok(self
            .appearance
            .reload(&self.application, &self.owner)
            .await
            .map_err(|error| ThemeFailure::Provider {
                message: error.to_string(),
            }))
    }
}

fn known_theme(name: &str) -> bool {
    name == "provider" || theme_provider::BUILTINS.contains(&name)
}

fn diagnostics(state: &State) -> Vec<GroupDiagnostic> {
    let mut declarations: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for ((owner, _), groups) in &state.declarations {
        for group in groups {
            declarations
                .entry(group.name.clone())
                .or_default()
                .insert(format!("{owner:?}: {}", group.purpose));
        }
    }
    for group in state.theme.groups.keys() {
        declarations.entry(group.clone()).or_default();
    }
    declarations
        .into_iter()
        .map(|(group, declarations)| {
            let assigned = state.resolved.assigned(&group);
            let source = if state.settings.overrides.groups.contains_key(&group) {
                "override"
            } else if !assigned {
                "missing"
            } else {
                &state.settings.theme
            };
            GroupDiagnostic {
                group,
                assigned,
                assignment_source: source.into(),
                declarations: declarations.into_iter().collect(),
            }
        })
        .collect()
}
