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
    /// provider 或配置合同中声明的主题名称。
    pub theme: String,
    /// 用户调色板及组赋值覆盖，同名assignment整体替换
    pub overrides: Theme,
    /// 显式颜色模式或按捕获的终端能力自动降色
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
/// 区分最后有效来源与最近失败尝试的主题状态；错误不清空有效主题
pub struct ThemeStatus {
    /// 最后有效提交版本
    pub revision: u64,
    /// 当前已接受的用户设置
    pub settings: ThemeSettings,
    /// 最后有效provider的BindingId显示值
    pub provider: Option<String>,
    /// 最后有效provider快照版本
    pub provider_revision: Option<u64>,
    /// 最近尝试读取的provider身份
    pub attempted_provider: Option<String>,
    /// 最近尝试的快照版本
    pub attempted_provider_revision: Option<u64>,
    /// 最近来源错误；不代表最后有效主题已失效
    pub source_error: Option<String>,
    /// 结合终端能力后的实际颜色模式
    pub effective_color_mode: ColorMode,
    /// 已应用来源和覆盖的最后有效主题定义
    pub theme: Theme,
    /// 各组声明、赋值和来源诊断
    pub diagnostics: Vec<GroupDiagnostic>,
}

#[derive(Clone, Debug, composition_compat::ComponentValue)]
#[component_value(name = "ui.theme.group_diagnostic", version = 1)]
/// 单个语义组的可检查赋值状态
pub struct GroupDiagnostic {
    /// 语义组名称
    pub group: String,
    /// 是否存在编译后赋值
    pub assigned: bool,
    /// override、missing或当前主题设置名称
    pub assignment_source: String,
    /// 声明该用途的owner及用途描述
    pub declarations: Vec<String>,
}

impl Appearance {
    /// 返回 provider 与固定可选名称；扩展实现由受管主题目录提供。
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
        } else if settings.theme != "mocha" {
            crate::components::theme_catalog::resolve(
                &self.application,
                &self.owner,
                &settings.theme,
            )
            .await?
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

    /// 保留覆盖和颜色模式，仅按expected切换主题名，失败保持整份旧状态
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

    /// 同步克隆当前有效状态与最近尝试诊断，不刷新来源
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

/// 受限v3管理接口，具有与v2控制面相同的授权要求
pub const MANAGEMENT: &str = "ui.theme_control/v3";

/// 结构化业务错误的主题管理门面；与v2及宿主配置共用Appearance
pub struct ThemeManager {
    pub(super) appearance: Appearance,
    pub(super) application: Application,
    pub(super) owner: GuestContext,
}

#[component_interface(namespace = "ui", name = "theme_control", version = 3)]
impl ThemeManager {
    /// 返回当前可选择名称，不调用提供者
    pub fn list(&self) -> Result<Vec<String>> {
        Ok(self.appearance.list())
    }
    /// 返回最后有效主题及最近来源尝试的可检查状态
    pub fn snapshot(&self) -> Result<ThemeStatus> {
        Ok(self.appearance.snapshot())
    }
    /// 原子设置完整候选；内层ThemeFailure保存未知主题、校验和revision错误
    ///
    /// 外层Result保留组件调用边界；异步编译失败不发布部分设置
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
    /// 保留覆盖和颜色模式并切换主题，返回新版本或结构化ThemeFailure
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
    /// 等待本次真实来源快照；失败为Provider，保留旧画面而不假称重载成功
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
